package com.crackrammer.prismlink

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.provider.OpenableColumns
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import com.crackrammer.prismlink.ui.AndroidLang
import com.crackrammer.prismlink.ui.AndroidSettingsScreen
import com.crackrammer.prismlink.ui.AndroidThemeMode
import com.crackrammer.prismlink.ui.DiscoveredLanHostCardAndroid
import com.crackrammer.prismlink.ui.FloatingControlOrb
import com.crackrammer.prismlink.ui.GamepadLayoutStore
import com.crackrammer.prismlink.ui.LocalPrismColors
import com.crackrammer.prismlink.ui.PcVirtualKeyboardBar
import com.crackrammer.prismlink.ui.PinSixBoxMobile
import com.crackrammer.prismlink.ui.PrismIcons
import com.crackrammer.prismlink.ui.PrismLinkMark
import com.crackrammer.prismlink.ui.PrismLinkTheme
import com.crackrammer.prismlink.ui.QrScannerSheet
import com.crackrammer.prismlink.ui.QuickPairSheet
import com.crackrammer.prismlink.ui.HostSettingsBottomSheet
import com.crackrammer.prismlink.ui.SavedHostCardAndroid
import com.crackrammer.prismlink.ui.VirtualGamepadOverlay
import com.crackrammer.prismlink.ui.linkBadgeTint
import com.crackrammer.prismlink.ui.rememberHardwarePeripheralState
import uniffi.prismlink_client_ffi.AndroidAnnotationEvent
import uniffi.prismlink_client_ffi.AndroidAnnotationPoint
import uniffi.prismlink_client_ffi.AndroidChatMessage
import uniffi.prismlink_client_ffi.AndroidConnectConfig
import uniffi.prismlink_client_ffi.AndroidControlHandoffEvent
import uniffi.prismlink_client_ffi.AndroidControlState
import uniffi.prismlink_client_ffi.AndroidDiscoveredHost
import uniffi.prismlink_client_ffi.AndroidDisplayInfo
import uniffi.prismlink_client_ffi.AndroidFileEntry
import uniffi.prismlink_client_ffi.AndroidFileTransferEvent
import uniffi.prismlink_client_ffi.AndroidPendingApproval
import uniffi.prismlink_client_ffi.AndroidTelemetrySnapshot
import uniffi.prismlink_client_ffi.PrismLinkAndroidClient
import uniffi.prismlink_client_ffi.PrismLinkFfiException
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.abs
import kotlin.math.roundToInt

enum class TouchControlMode { Trackpad, DirectTouch }

private enum class HomeTab { Devices, Settings }

private data class ConnectTargetSnapshot(
    val candidates: List<String>,
    val udpPort: Int,
    val pin: String,
    val hostId: String?,
    val password: String,
    val relayServer: String?,
    val relayKey: String?,
    val nameHint: String,
    val wolMac: String?,
    val autoUnlockOnConnect: Boolean = false,
    val overrideWidth: Int? = null,
    val overrideHeight: Int? = null,
    val overrideFps: Int? = null,
    val overrideCodec: String? = null,
)

private data class PinChallengeState(
    val target: ConnectTargetSnapshot,
    val hostName: String,
    val fingerprint: String,
    val unattendedPasswordAccepted: Boolean,
)

private data class DrawnStroke(
    val strokeId: ULong,
    val isLaser: Boolean,
    val colorArgb: UInt,
    val strokeWidth: Float,
    val points: List<Pair<Float, Float>>,
    val createdMs: Long,
)

class MainActivity : ComponentActivity() {
    // Persistent 0600 Ed25519 identity inside app-private filesDir
    private val client by lazy {
        PrismLinkAndroidClient.newWithStorageDir(filesDir.absolutePath)
    }
    private val pendingDeepLink = mutableStateOf<String?>(null)
    @Volatile
    private var streamingActive: Boolean = false
    @Volatile
    private var modalOverlayOpen: Boolean = false
    private var hwGamepadButtons: Int = 0
    private var hwLx: Short = 0
    private var hwLy: Short = 0
    private var hwRx: Short = 0
    private var hwRy: Short = 0
    private var hwLt: UShort = 0u
    private var hwRt: UShort = 0u

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        pendingDeepLink.value = intent?.dataString
        setContent {
            val prefs = remember { getSharedPreferences("prismlink_ui_prefs", Context.MODE_PRIVATE) }
            var themeMode by remember {
                val saved = prefs.getString("theme_mode", "System")
                mutableStateOf(
                    runCatching { AndroidThemeMode.valueOf(saved ?: "System") }
                        .getOrDefault(AndroidThemeMode.System),
                )
            }
            var lang by remember {
                val saved = prefs.getString("lang", null)
                val initial = when (saved) {
                    "En" -> AndroidLang.En
                    "ZhCn" -> AndroidLang.ZhCn
                    else -> if (Locale.getDefault().language.startsWith("zh")) AndroidLang.ZhCn else AndroidLang.En
                }
                mutableStateOf(initial)
            }
            var isStreaming by remember { mutableStateOf(false) }
            var keepScreenOn by remember { mutableStateOf(true) }
            val darkTheme = when (themeMode) {
                AndroidThemeMode.System -> isSystemInDarkTheme()
                AndroidThemeMode.Dark -> true
                AndroidThemeMode.Light -> false
            }

            LaunchedEffect(darkTheme, isStreaming, keepScreenOn) {
                requestedOrientation = if (isStreaming) {
                    ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                } else {
                    ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                }
                if (isStreaming && keepScreenOn) {
                    window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                } else {
                    window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                }
                val controller = WindowCompat.getInsetsController(window, window.decorView)
                controller.isAppearanceLightStatusBars = !darkTheme
                controller.isAppearanceLightNavigationBars = !darkTheme
                if (isStreaming) {
                    controller.systemBarsBehavior =
                        WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                    controller.hide(WindowInsetsCompat.Type.systemBars())
                } else {
                    controller.show(WindowInsetsCompat.Type.systemBars())
                }
            }

            PrismLinkTheme(darkTheme = darkTheme) {
                PrismLinkApp(
                    client = client,
                    lang = lang,
                    onSelectLang = { next ->
                        lang = next
                        prefs.edit().putString("lang", next.name).apply()
                    },
                    themeMode = themeMode,
                    onSelectTheme = { next ->
                        themeMode = next
                        prefs.edit().putString("theme_mode", next.name).apply()
                    },
                    incomingDeepLink = pendingDeepLink.value,
                    onDeepLinkConsumed = { pendingDeepLink.value = null },
                    onStreamingChanged = { active ->
                        streamingActive = active
                        isStreaming = active
                        if (!active) modalOverlayOpen = false
                    },
                    onModalOverlayChanged = { open -> modalOverlayOpen = open },
                    onKeepScreenOnChanged = { enabled -> keepScreenOn = enabled },
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        pendingDeepLink.value = intent.dataString
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        // Guard against hijacking keyboard input when chat/files/dictation/disconnect dialogs are open!
        if (streamingActive && !modalOverlayOpen) {
            val src = event.source
            val isGamepad = (src and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD ||
                (src and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK
            if (isGamepad) {
                val bit = AndroidHidMapper.gamepadButtonBit(event.keyCode)
                if (bit != null && event.repeatCount == 0) {
                    val pressed = event.action == KeyEvent.ACTION_DOWN
                    hwGamepadButtons = if (pressed) hwGamepadButtons or bit else hwGamepadButtons and bit.inv()
                    client.sendGamepadState(0u, hwGamepadButtons.toUInt(), hwLx, hwLy, hwRx, hwRy, hwLt, hwRt)
                    return true
                }
            }
            val isExternalKb = (src and InputDevice.SOURCE_KEYBOARD) == InputDevice.SOURCE_KEYBOARD &&
                event.device?.isExternal == true
            if (isExternalKb) {
                val hid = AndroidHidMapper.keyCodeToHidUsage(event.keyCode)
                if (hid != null) {
                    if (event.action == KeyEvent.ACTION_DOWN) {
                        client.sendKey(hid, true)
                        return true
                    } else if (event.action == KeyEvent.ACTION_UP) {
                        client.sendKey(hid, false)
                        return true
                    }
                }
            }
        }
        return super.dispatchKeyEvent(event)
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
        if (streamingActive && !modalOverlayOpen &&
            (event.source and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK &&
            event.action == MotionEvent.ACTION_MOVE
        ) {
            hwLx = AndroidHidMapper.axisToShort(event.getAxisValue(MotionEvent.AXIS_X))
            hwLy = AndroidHidMapper.axisToShort(event.getAxisValue(MotionEvent.AXIS_Y))
            hwRx = AndroidHidMapper.axisToShort(event.getAxisValue(MotionEvent.AXIS_Z))
            hwRy = AndroidHidMapper.axisToShort(event.getAxisValue(MotionEvent.AXIS_RZ))
            hwLt = AndroidHidMapper.triggerToUShort(event, MotionEvent.AXIS_LTRIGGER, MotionEvent.AXIS_BRAKE)
            hwRt = AndroidHidMapper.triggerToUShort(event, MotionEvent.AXIS_RTRIGGER, MotionEvent.AXIS_GAS)
            val hatX = event.getAxisValue(MotionEvent.AXIS_HAT_X)
            val hatY = event.getAxisValue(MotionEvent.AXIS_HAT_Y)
            var btns = hwGamepadButtons and ((1 shl 11) or (1 shl 12) or (1 shl 13) or (1 shl 14)).inv()
            if (hatY < -0.5f) btns = btns or (1 shl 11)
            if (hatY > 0.5f) btns = btns or (1 shl 12)
            if (hatX < -0.5f) btns = btns or (1 shl 13)
            if (hatX > 0.5f) btns = btns or (1 shl 14)
            hwGamepadButtons = btns
            client.sendGamepadState(0u, hwGamepadButtons.toUInt(), hwLx, hwLy, hwRx, hwRy, hwLt, hwRt)
            return true
        }
        return super.dispatchGenericMotionEvent(event)
    }

    override fun onDestroy() {
        super.onDestroy()
        streamingActive = false
        modalOverlayOpen = false
        client.disconnect()
    }
}

private fun formatEndpointHostPort(raw: String, defaultPort: Int = 48989): String {
    val s = raw.trim()
    if (s.isEmpty()) return ""
    if (s.startsWith("[")) {
        val close = s.indexOf(']')
        if (close > 1) {
            return if (s.length > close + 1 && s[close + 1] == ':') s else "$s:$defaultPort"
        }
    }
    val firstColon = s.indexOf(':')
    val lastColon = s.lastIndexOf(':')
    if (firstColon != -1 && firstColon != lastColon) {
        return "[$s]:$defaultPort"
    }
    return if (lastColon > 0) s else "$s:$defaultPort"
}

@Composable
private fun PrismLinkApp(
    client: PrismLinkAndroidClient,
    lang: AndroidLang,
    onSelectLang: (AndroidLang) -> Unit,
    themeMode: AndroidThemeMode,
    onSelectTheme: (AndroidThemeMode) -> Unit,
    incomingDeepLink: String?,
    onDeepLinkConsumed: () -> Unit,
    onStreamingChanged: (Boolean) -> Unit,
    onModalOverlayChanged: (Boolean) -> Unit,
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
    var filterMode by remember { mutableStateOf("all") }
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
            val found = withContext(Dispatchers.IO) {
                val wifiMgr = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                val mLock = runCatching {
                    wifiMgr?.createMulticastLock("prismlink-mdns")?.apply {
                        setReferenceCounted(false)
                        acquire()
                    }
                }.getOrNull()
                try {
                    client.discoverLanHosts(1200u)
                } finally {
                    runCatching { mLock?.release() }
                }
            }
            discoveredHosts = found
            scanningLan = false
            if (found.isEmpty()) {
                showNotice(if (zh) "未在局域网发现新主机" else "No new hosts discovered on LAN")
            }
        }
    }

    LaunchedEffect(Unit) {
        scanLanHosts()
    }

    fun buildConnectConfig(target: ConnectTargetSnapshot): AndroidConnectConfig {
        val cleanedCands = target.candidates
            .map { formatEndpointHostPort(it) }
            .filter { it.isNotEmpty() }
        return AndroidConnectConfig(
            candidateTcpAddrs = cleanedCands,
            udpPort = target.udpPort.coerceIn(1, 65535).toUShort(),
            pin = target.pin.trim().ifEmpty { null },
            expectedHostId = target.hostId?.trim()?.ifEmpty { null },
            // NEVER trim passwords (whitespace is valid password entropy)
            unattendedPassword = target.password.ifEmpty { null },
            relayServer = target.relayServer?.trim()?.ifEmpty { null },
            relayKey = target.relayKey?.trim()?.ifEmpty { null },
            codec = target.overrideCodec?.takeIf { it.isNotBlank() } ?: settings.codec,
            width = (target.overrideWidth ?: settings.width).toUInt(),
            height = (target.overrideHeight ?: settings.height).toUInt(),
            fps = (target.overrideFps ?: settings.fps).toUInt(),
            bitrateKbps = (settings.bitrateMbps * 1000).toUInt(),
            chroma444 = settings.chroma444,
            hdr10 = settings.hdr10,
            muteHostSpeakers = settings.muteHostSpeakers,
            requestAutoUnlock = target.autoUnlockOnConnect,
            audioLayout = settings.audioLayout,
        )
    }

    fun triggerConnect(target: ConnectTargetSnapshot) {
        if (connecting) return
        connecting = true
        lastTarget = target
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { client.connectWithConfig(buildConnectConfig(target)) }
            }
            connecting = false
            pendingApproval = null
            result.onSuccess { negotiated ->
                pinChallenge = null
                val primaryAddr = target.candidates.firstOrNull()?.let { formatEndpointHostPort(it) } ?: ""
                val verifiedHostId = client.connectedHostId() ?: target.hostId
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
        }
    }

    LaunchedEffect(incomingDeepLink) {
        val parsed = PairUriParser.parse(incomingDeepLink)
        if (parsed != null) {
            onDeepLinkConsumed()
            if (parsed.isExpired()) {
                showNotice(if (zh) "配对二维码已过期，请在被控端重新生成" else "Pairing QR expired; regenerate on Host")
            } else {
                pendingDeepLinkConfirm = parsed
            }
        }
    }

    // Active Stream Screen
    if (connectedCodec != null) {
        StreamScreen(
            zh = zh,
            client = client,
            settings = settings,
            negotiatedCodec = connectedCodec!!,
            onModalOverlayChanged = onModalOverlayChanged,
            onReconnect = {
                val target = lastTarget ?: return@StreamScreen null
                withContext(Dispatchers.IO) {
                    runCatching { client.connectWithConfig(buildConnectConfig(target)) }.getOrNull()
                }
            },
            onDisconnect = {
                client.disconnect()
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
                if (parsed.isExpired()) {
                    showNotice(if (zh) "配对二维码已过期" else "Pairing QR code expired")
                } else {
                    pendingDeepLinkConfirm = parsed
                }
            },
            onDismiss = { showQrScanner = false },
        )
        return
    }

    // Pending Host Operator Approval Dialog
    pendingApproval?.let { appr ->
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
                            "正在等待 ${appr.hostName} 操作者点击「允许」或「仅观看」（剩余 ${appr.timeoutSecs} 秒）…"
                        } else {
                            "Waiting for ${appr.hostName} operator approval (up to ${appr.timeoutSecs}s)…"
                        },
                    )
                    if (appr.detail.isNotBlank()) {
                        Text(appr.detail, fontSize = 12.sp, fontFamily = FontFamily.Monospace)
                    }
                    LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                }
            },
            confirmButton = {
                OutlinedButton(onClick = { client.cancelConnect() }) {
                    Text(if (zh) "取消连接" else "Cancel")
                }
            },
        )
    }

    // H-5 Secure Deep-Link / QR Pairing Confirmation Dialog (strictly isolated credentials!)
    pendingDeepLinkConfirm?.let { parsed ->
        AlertDialog(
            onDismissRequest = { pendingDeepLinkConfirm = null },
            containerColor = colors.cardSurface,
            titleContentColor = colors.textPrimary,
            textContentColor = colors.textSecondary,
            title = { Text(if (zh) "信任并连接配对主机？" else "Trust & Connect Host?") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(
                        text = parsed.hostName ?: "PrismLink Host",
                        color = colors.textPrimary,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "ID: ${parsed.hostId.takeLast(16).uppercase()}",
                        fontSize = 12.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                    val ep = parsed.addrs.joinToString(", ").ifBlank { parsed.relayServer ?: "LAN" }
                    Text(
                        text = ep,
                        fontSize = 12.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        pendingDeepLinkConfirm = null
                        val candidates = parsed.addrs.map { ip ->
                            val fmt = if (ip.contains(':')) "[$ip]" else ip
                            "$fmt:${parsed.tcpPort}"
                        }
                        triggerConnect(
                            ConnectTargetSnapshot(
                                candidates = candidates,
                                udpPort = parsed.udpPort,
                                pin = parsed.pin.orEmpty(),
                                hostId = parsed.hostId,
                                // H-5: NEVER forward unrelated password or global relayKey to deep links
                                password = "",
                                relayServer = parsed.relayServer,
                                relayKey = null,
                                nameHint = parsed.hostName ?: "PrismLink Host",
                                wolMac = null,
                            ),
                        )
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
                ) {
                    Text(if (zh) "信任并连接" else "Trust & Connect")
                }
            },
            dismissButton = {
                TextButton(onClick = { pendingDeepLinkConfirm = null }) {
                    Text(if (zh) "取消" else "Cancel")
                }
            },
        )
    }

    // Interactive PIN / Unattended Password Challenge Dialog
    pinChallenge?.let { ch ->
        var pinInput by remember(ch) { mutableStateOf("") }
        var pwInput by remember(ch) { mutableStateOf("") }
        var usePw by remember(ch) { mutableStateOf(false) }

        AlertDialog(
            onDismissRequest = { pinChallenge = null },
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
                        text = "${ch.hostName} (${ch.fingerprint})",
                        color = colors.textPrimary,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 12.5.sp,
                    )
                    if (ch.unattendedPasswordAccepted) {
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
                        val nextTarget = ch.target.copy(
                            pin = if (usePw) "" else pinInput,
                            password = if (usePw) pwInput else "",
                        )
                        pinChallenge = null
                        triggerConnect(nextTarget)
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
                ) {
                    Text(if (zh) "验证连接" else "Verify & Connect")
                }
            },
            dismissButton = {
                TextButton(onClick = { pinChallenge = null }) {
                    Text(if (zh) "取消" else "Cancel")
                }
            },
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
            onParsedUriConnect = { parsed -> pendingDeepLinkConfirm = parsed },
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
            if (activeTab == HomeTab.Settings) {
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
            } else {
                val filteredSaved = remember(savedHosts, filterMode, searchQuery) {
                    savedHosts.filter { h ->
                        val matchFilter = when (filterMode) {
                            "favorites" -> h.favorite
                            "lan" -> h.linkBadge.contains("LAN", ignoreCase = true)
                            "relay" -> h.linkBadge.contains("Relay", ignoreCase = true) ||
                                h.linkBadge.contains("Tailscale", ignoreCase = true)
                            else -> true
                        }
                        val q = searchQuery.trim().lowercase()
                        val matchSearch = q.isEmpty() ||
                            h.displayName.lowercase().contains(q) ||
                            h.tcpAddr.lowercase().contains(q) ||
                            (h.hostId?.lowercase()?.contains(q) == true)
                        matchFilter && matchSearch
                    }
                }

                // Deduplicate LAN discovered hosts that are already saved by hostId or tcpAddr
                val unsavedDiscovered = remember(discoveredHosts, savedHosts) {
                    val savedIds = savedHosts.mapNotNull { it.hostId }.toSet()
                    val savedAddrs = savedHosts.map { it.tcpAddr }.toSet()
                    discoveredHosts.filter { d ->
                        d.hostId !in savedIds && d.primaryTcpAddr !in savedAddrs
                    }
                }

                LazyColumn(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(contentPadding),
                    contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    if (connecting) {
                        item {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(12.dp))
                                    .background(colors.accentSoft)
                                    .border(1.dp, colors.accentPrimary.copy(alpha = 0.4f), RoundedCornerShape(12.dp))
                                    .padding(horizontal = 14.dp, vertical = 10.dp),
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(16.dp),
                                    strokeWidth = 2.dp,
                                    color = colors.accentPrimary,
                                )
                                Text(
                                    text = if (zh) "正在建立端到端加密串流通道…" else "Establishing encrypted stream…",
                                    color = colors.textPrimary,
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }
                        }
                    }

                    // Filter & Search bar when saved hosts exist
                    if (savedHosts.isNotEmpty()) {
                        if (savedHosts.size >= 4) {
                            item {
                                OutlinedTextField(
                                    value = searchQuery,
                                    onValueChange = { searchQuery = it },
                                    placeholder = { Text(if (zh) "搜索主机名称或 IP…" else "Search hosts or IP…") },
                                    leadingIcon = {
                                        Icon(PrismIcons.Search, contentDescription = null, tint = colors.textMuted, modifier = Modifier.size(18.dp))
                                    },
                                    singleLine = true,
                                    shape = RoundedCornerShape(12.dp),
                                    modifier = Modifier.fillMaxWidth(),
                                )
                            }
                        }

                        item {
                            LazyRow(
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                val filters = listOf(
                                    "all" to (if (zh) "全部 (${savedHosts.size})" else "All (${savedHosts.size})"),
                                    "favorites" to (if (zh) "收藏" else "Favorites"),
                                    "lan" to "LAN",
                                    "relay" to (if (zh) "异地/中继" else "Remote"),
                                )
                                items(filters) { (key, label) ->
                                    val selected = filterMode == key
                                    Row(
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(999.dp))
                                            .background(if (selected) colors.accentSoft else colors.cardSurface)
                                            .border(
                                                1.dp,
                                                if (selected) colors.accentPrimary else colors.hairlineBorder,
                                                RoundedCornerShape(999.dp),
                                            )
                                            .clickable { filterMode = key }
                                            .padding(horizontal = 12.dp, vertical = 6.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                                    ) {
                                        if (key == "favorites") {
                                            Icon(
                                                imageVector = if (selected) PrismIcons.StarFilled else PrismIcons.StarOutline,
                                                contentDescription = null,
                                                tint = if (selected) colors.statusDerp else colors.textSecondary,
                                                modifier = Modifier.size(13.dp),
                                            )
                                        }
                                        Text(
                                            text = label,
                                            color = if (selected) colors.accentPrimary else colors.textSecondary,
                                            fontSize = 12.sp,
                                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                                        )
                                    }
                                }
                            }
                        }
                    }

                    // Newly discovered LAN hosts section
                    if (unsavedDiscovered.isNotEmpty()) {
                        item {
                            Text(
                                text = if (zh) "局域网发现 (${unsavedDiscovered.size})" else "Discovered on LAN (${unsavedDiscovered.size})",
                                color = colors.statusLan,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.SemiBold,
                                modifier = Modifier.padding(top = 2.dp),
                            )
                        }
                        items(unsavedDiscovered, key = { "lan:${it.hostId}:${it.primaryTcpAddr}" }) { lan ->
                            DiscoveredLanHostCardAndroid(
                                host = lan,
                                zh = zh,
                                connecting = connecting,
                                onConnect = {
                                    triggerConnect(
                                        ConnectTargetSnapshot(
                                            candidates = listOf(lan.primaryTcpAddr),
                                            udpPort = lan.udpPort.toInt(),
                                            pin = "",
                                            hostId = lan.hostId,
                                            password = "",
                                            relayServer = null,
                                            relayKey = null,
                                            nameHint = lan.displayName,
                                            wolMac = lan.wolMac,
                                        ),
                                    )
                                },
                            )
                        }
                    }

                    // Saved Hosts list or Rich Empty State
                    if (filteredSaved.isEmpty() && unsavedDiscovered.isEmpty()) {
                        item {
                            Surface(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(top = 18.dp)
                                    .clip(RoundedCornerShape(20.dp))
                                    .border(1.dp, colors.hairlineBorder, RoundedCornerShape(20.dp)),
                                color = colors.cardSurface,
                            ) {
                                Column(
                                    modifier = Modifier.padding(horizontal = 24.dp, vertical = 34.dp),
                                    horizontalAlignment = Alignment.CenterHorizontally,
                                    verticalArrangement = Arrangement.spacedBy(12.dp),
                                ) {
                                    PrismLinkMark(size = 56.dp)
                                    Text(
                                        text = if (zh) "准备连接您的电脑" else "Ready to Connect Your PC",
                                        color = colors.textPrimary,
                                        fontSize = 17.sp,
                                        fontWeight = FontWeight.Bold,
                                    )
                                    Text(
                                        text = if (zh) {
                                            "扫描电脑端 PrismLink 配对二维码，或点击扫描发现局域网内已运行的被控端主机。"
                                        } else {
                                            "Scan the pairing QR code on your desktop PrismLink Host, or scan your local network."
                                        },
                                        color = colors.textSecondary,
                                        fontSize = 13.sp,
                                        textAlign = TextAlign.Center,
                                    )
                                    Spacer(modifier = Modifier.height(4.dp))
                                    Button(
                                        onClick = { showQrScanner = true },
                                        modifier = Modifier.fillMaxWidth(),
                                        shape = RoundedCornerShape(12.dp),
                                        colors = ButtonDefaults.buttonColors(
                                            containerColor = colors.accentPrimary,
                                            contentColor = Color.White,
                                        ),
                                    ) {
                                        Icon(PrismIcons.QrCode, contentDescription = null, modifier = Modifier.size(16.dp))
                                        Spacer(modifier = Modifier.width(8.dp))
                                        Text(if (zh) "扫码配对主机" else "Scan Pairing QR")
                                    }
                                    Row(
                                        modifier = Modifier.fillMaxWidth(),
                                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                                    ) {
                                        OutlinedButton(
                                            onClick = { scanLanHosts() },
                                            modifier = Modifier.weight(1f),
                                            shape = RoundedCornerShape(12.dp),
                                        ) {
                                            Icon(PrismIcons.Wifi, contentDescription = null, modifier = Modifier.size(15.dp))
                                            Spacer(modifier = Modifier.width(6.dp))
                                            Text(if (zh) "扫描局域网" else "Scan LAN", fontSize = 12.5.sp)
                                        }
                                        OutlinedButton(
                                            onClick = {
                                                quickPairInitialTab = 2
                                                showQuickPairSheet = true
                                            },
                                            modifier = Modifier.weight(1f),
                                            shape = RoundedCornerShape(12.dp),
                                        ) {
                                            Icon(PrismIcons.Plus, contentDescription = null, modifier = Modifier.size(15.dp))
                                            Spacer(modifier = Modifier.width(6.dp))
                                            Text(if (zh) "手动添加" else "Add Manual", fontSize = 12.5.sp)
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        if (filteredSaved.isNotEmpty() && unsavedDiscovered.isNotEmpty()) {
                            item {
                                Text(
                                    text = if (zh) "已保存设备 (${filteredSaved.size})" else "Saved Devices (${filteredSaved.size})",
                                    color = colors.textSecondary,
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    modifier = Modifier.padding(top = 4.dp),
                                )
                            }
                        }
                        items(filteredSaved, key = { it.id }) { host ->
                            SavedHostCardAndroid(
                                host = host,
                                zh = zh,
                                specBadge = host.effectiveSpecBadge(settings),
                                connecting = connecting,
                                onConnect = {
                                    triggerConnect(
                                        ConnectTargetSnapshot(
                                            candidates = host.candidateAddrs.ifEmpty {
                                                if (host.tcpAddr.isNotBlank()) listOf(host.tcpAddr) else emptyList()
                                            },
                                            udpPort = host.udpPort,
                                            pin = "",
                                            hostId = host.hostId,
                                            password = "",
                                            relayServer = host.relayServer ?: settings.defaultRelayServer.ifBlank { null },
                                            relayKey = settings.defaultRelayKey.ifBlank { null },
                                            nameHint = host.displayName,
                                            wolMac = host.wolMac,
                                            autoUnlockOnConnect = host.autoUnlockOnConnect,
                                            overrideWidth = host.overrideWidth,
                                            overrideHeight = host.overrideHeight,
                                            overrideFps = host.overrideFps,
                                            overrideCodec = host.overrideCodec,
                                        ),
                                    )
                                },
                                onToggleFavorite = {
                                    savedHosts = SavedHostStore.toggleFavorite(hostPrefs, host.id)
                                },
                                onEdit = { editingHost = host },
                                onWake = host.wolMac?.let { mac ->
                                    {
                                        scope.launch {
                                            val ok = withContext(Dispatchers.IO) {
                                                runCatching { client.wakeHostWol(mac) }.isSuccess
                                            }
                                            showNotice(
                                                if (ok) (if (zh) "已向 ${host.displayName} 发送唤醒魔术包" else "Sent WoL magic packet to ${host.displayName}")
                                                else (if (zh) "发送 WoL 失败" else "Failed to send WoL"),
                                            )
                                        }
                                    }
                                },
                                onCopyAddress = {
                                    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                                    val addr = host.tcpAddr.ifBlank { host.relayServer.orEmpty() }
                                    if (addr.isNotBlank()) {
                                        cm?.setPrimaryClip(ClipData.newPlainText("PrismLink Host", addr))
                                        showNotice(if (zh) "已复制地址：$addr" else "Copied: $addr")
                                    }
                                },
                                onRemove = {
                                    savedHosts = SavedHostStore.remove(hostPrefs, host.id)
                                },
                            )
                        }
                    }

                    item { Spacer(modifier = Modifier.height(20.dp)) }
                }
            }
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
                        onClick = { activeTab = HomeTab.Devices },
                        icon = { Icon(PrismIcons.Monitor, contentDescription = null, modifier = Modifier.size(20.dp)) },
                        label = { Text(if (zh) "设备" else "Devices", fontSize = 11.sp) },
                    )
                    NavigationRailItem(
                        selected = activeTab == HomeTab.Settings,
                        onClick = { activeTab = HomeTab.Settings },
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
                            title = if (activeTab == HomeTab.Devices) (if (zh) "我的设备" else "My Devices") else (if (zh) "客户端设置" else "Settings"),
                            showBrand = false,
                            scanningLan = scanningLan,
                            themeMode = themeMode,
                            onScanLan = if (activeTab == HomeTab.Devices) ({ scanLanHosts() }) else null,
                            onCycleTheme = {
                                val next = when (themeMode) {
                                    AndroidThemeMode.System -> AndroidThemeMode.Dark
                                    AndroidThemeMode.Dark -> AndroidThemeMode.Light
                                    AndroidThemeMode.Light -> AndroidThemeMode.System
                                }
                                onSelectTheme(next)
                            },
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
                        title = if (activeTab == HomeTab.Devices) "PrismLink" else (if (zh) "设置" else "Settings"),
                        showBrand = activeTab == HomeTab.Devices,
                        scanningLan = scanningLan,
                        themeMode = themeMode,
                        onScanLan = if (activeTab == HomeTab.Devices) ({ scanLanHosts() }) else null,
                        onCycleTheme = {
                            val next = when (themeMode) {
                                AndroidThemeMode.System -> AndroidThemeMode.Dark
                                AndroidThemeMode.Dark -> AndroidThemeMode.Light
                                AndroidThemeMode.Light -> AndroidThemeMode.System
                            }
                            onSelectTheme(next)
                        },
                    )
                },
                bottomBar = {
                    NavigationBar(
                        containerColor = colors.sidebarBg,
                        tonalElevation = 0.dp,
                    ) {
                        NavigationBarItem(
                            selected = activeTab == HomeTab.Devices,
                            onClick = { activeTab = HomeTab.Devices },
                            icon = { Icon(PrismIcons.Monitor, contentDescription = null, modifier = Modifier.size(21.dp)) },
                            label = { Text(if (zh) "设备" else "Devices", fontSize = 11.5.sp) },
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
                            selected = activeTab == HomeTab.Settings,
                            onClick = { activeTab = HomeTab.Settings },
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

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun StreamScreen(
    zh: Boolean,
    client: PrismLinkAndroidClient,
    settings: AndroidClientSettings,
    negotiatedCodec: String,
    onModalOverlayChanged: (Boolean) -> Unit,
    onReconnect: suspend () -> String?,
    onDisconnect: () -> Unit,
) {
    val context = LocalContext.current
    val colors = LocalPrismColors.current
    val scope = rememberCoroutineScope()
    val peripherals by rememberHardwarePeripheralState()
    val layoutPrefs = remember { context.getSharedPreferences("prismlink_gamepad_layout", Context.MODE_PRIVATE) }

    var touchMode by remember { mutableStateOf(settings.defaultTouchMode) }
    var showGamepadManual by remember { mutableStateOf(false) }
    var editGamepadLayout by remember { mutableStateOf(false) }
    var layoutProfiles by remember { mutableStateOf(GamepadLayoutStore.load(layoutPrefs).first) }
    var activeLayoutId by remember { mutableStateOf(GamepadLayoutStore.load(layoutPrefs).second) }
    val activeLayout = layoutProfiles.firstOrNull { it.id == activeLayoutId } ?: layoutProfiles.first()

    var micEnabled by remember { mutableStateOf(false) }
    var hostAudioMuted by remember { mutableStateOf(settings.muteHostSpeakers) }
    var showPcKeyboard by remember { mutableStateOf(false) }
    var showDictationBar by remember { mutableStateOf(false) }
    var dictationText by remember { mutableStateOf("") }
    var telemetry by remember { mutableStateOf<AndroidTelemetrySnapshot?>(null) }
    var hostPerms by remember { mutableStateOf(client.sessionPermissions()) }
    var displays by remember { mutableStateOf<List<AndroidDisplayInfo>>(client.displays()) }
    var activeDisplayId by remember { mutableIntStateOf(displays.firstOrNull()?.displayId?.toInt() ?: 0) }
    var activeVirtualDisplayId by remember { mutableStateOf(client.activeVirtualDisplayId()) }
    var privacyOn by remember { mutableStateOf(false) }
    var reconnectingAttempt by remember { mutableIntStateOf(0) }
    var userEnded by remember { mutableStateOf(false) }
    var showDisconnectConfirm by remember { mutableStateOf(false) }

    // Video aspect ratio tracking (M2 fix: never stretch 16:9 onto 20:9 phone screen!)
    var videoWidth by remember { mutableIntStateOf(settings.width.coerceAtLeast(16)) }
    var videoHeight by remember { mutableIntStateOf(settings.height.coerceAtLeast(16)) }

    // Panels: Chat / Files / Controls / Whiteboard / Incoming File Offer
    var showChatSheet by remember { mutableStateOf(false) }
    val chatMessages = remember { mutableStateListOf<AndroidChatMessage>() }
    var chatDraft by remember { mutableStateOf("") }
    var chatUnread by remember { mutableIntStateOf(0) }
    var streamToastTitle by remember { mutableStateOf<String?>(null) }
    var streamToastBody by remember { mutableStateOf("") }
    var streamToastOpenChat by remember { mutableStateOf(false) }
    var streamToastNonce by remember { mutableIntStateOf(0) }

    val notifPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { }

    LaunchedEffect(settings.notificationsEnabled) {
        if (settings.notificationsEnabled && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
                notifPermLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
        }
    }

    LaunchedEffect(streamToastNonce) {
        if (streamToastTitle != null) {
            delay(5000L)
            streamToastTitle = null
        }
    }

    fun showClientNotification(title: String, body: String, openChat: Boolean, notifId: Int) {
        streamToastTitle = title
        streamToastBody = body
        streamToastOpenChat = openChat
        streamToastNonce += 1
        postPrismLinkNotification(context, notifId, title, body)
    }

    var showFilesSheet by remember { mutableStateOf(false) }
    var remotePath by remember { mutableStateOf("") }
    var remoteEntries by remember { mutableStateOf<List<AndroidFileEntry>>(emptyList()) }
    var activeTransfer by remember { mutableStateOf<AndroidFileTransferEvent?>(null) }
    var completedDownloadFile by remember { mutableStateOf<File?>(null) }
    var pendingFileOffer by remember { mutableStateOf<AndroidFileTransferEvent?>(null) }
    var fileStatusText by remember { mutableStateOf<String?>(null) }
    var newFolderName by remember { mutableStateOf("") }
    var confirmDeletePath by remember { mutableStateOf<String?>(null) }

    var showControlsSheet by remember { mutableStateOf(false) }
    var confirmPowerAction by remember { mutableStateOf<String?>(null) }

    var showWhiteboard by remember { mutableStateOf(false) }
    var wbLaserMode by remember { mutableStateOf(false) }
    var wbColorIdx by remember { mutableIntStateOf(0) }
    val wbColors = remember {
        listOf(0xFFFF3B30u, 0xFFF59E0Bu, 0xFF10B981u, 0xFF38BDF8u, 0xFFFFFFFFu)
    }
    val wbStrokes = remember { mutableStateListOf<DrawnStroke>() }
    var wbActivePts by remember { mutableStateOf<List<Pair<Float, Float>>>(emptyList()) }
    var wbNextStrokeId by remember { mutableStateOf(1UL) }

    // Pinch-to-zoom & pan transform state (1.0x..3.0x)
    var zoomScale by remember { mutableFloatStateOf(1f) }
    var panOffset by remember { mutableStateOf(Offset.Zero) }
    var videoBoxSize by remember { mutableStateOf(IntSize(1, 1)) }

    val anyOverlayOpen = showChatSheet || showFilesSheet || showControlsSheet ||
        showDictationBar || showDisconnectConfirm || pendingFileOffer != null
    LaunchedEffect(anyOverlayOpen) {
        onModalOverlayChanged(anyOverlayOpen)
    }

    // M2 BackHandler: cleanly close overlays or prompt before disconnecting
    BackHandler {
        when {
            showChatSheet -> showChatSheet = false
            showFilesSheet -> showFilesSheet = false
            showControlsSheet -> showControlsSheet = false
            showDictationBar -> showDictationBar = false
            showPcKeyboard -> showPcKeyboard = false
            showWhiteboard -> showWhiteboard = false
            editGamepadLayout -> editGamepadLayout = false
            else -> showDisconnectConfirm = true
        }
    }

    // M2 Upload File Picker (`OpenDocument`)
    val uploadPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch(Dispatchers.IO) {
            runCatching {
                val displayName = context.contentResolver.query(uri, null, null, null, null)?.use { c ->
                    val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0 && c.moveToFirst()) c.getString(idx) else null
                } ?: "upload_${System.currentTimeMillis()}"
                val safeName = displayName.replace(Regex("[^A-Za-z0-9._\\-\\u4e00-\\u9fff]"), "_")
                val uploadDir = File(context.cacheDir, "uploads").apply { mkdirs() }
                val tmp = File(uploadDir, safeName)
                context.contentResolver.openInputStream(uri)?.use { input ->
                    tmp.outputStream().use { out -> input.copyTo(out) }
                }
                val targetDir = if (remotePath.isBlank()) "" else "@browse:$remotePath"
                client.uploadFile(tmp.absolutePath, targetDir)
                withContext(Dispatchers.Main) {
                    fileStatusText = if (zh) "正在上传：$safeName…" else "Uploading $safeName…"
                }
            }.onFailure { err ->
                withContext(Dispatchers.Main) {
                    fileStatusText = err.message ?: (if (zh) "读取文件失败" else "Failed to read file")
                }
            }
        }
    }

    // M2 Export Downloaded File via SAF (`CreateDocument`)
    val exportPicker = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("*/*")) { uri: Uri? ->
        val src = completedDownloadFile ?: return@rememberLauncherForActivityResult
        if (uri == null || !src.isFile) return@rememberLauncherForActivityResult
        scope.launch(Dispatchers.IO) {
            runCatching {
                context.contentResolver.openOutputStream(uri)?.use { out ->
                    src.inputStream().use { inp -> inp.copyTo(out) }
                }
                withContext(Dispatchers.Main) {
                    fileStatusText = if (zh) "已导出至所选目录：${src.name}" else "Exported ${src.name}"
                }
            }.onFailure { err ->
                withContext(Dispatchers.Main) {
                    fileStatusText = err.message ?: (if (zh) "导出失败" else "Export failed")
                }
            }
        }
    }

    var controlState by remember { mutableStateOf<AndroidControlState?>(null) }
    var pendingHandoff by remember { mutableStateOf<AndroidControlHandoffEvent?>(null) }
    var handoffBannerMsg by remember { mutableStateOf<String?>(null) }
    val effectiveViewOnly =
        hostPerms.viewOnly || !hostPerms.allowKeyboardMouse || (controlState?.isController == false)
    val effectiveShowGamepad = (showGamepadManual || editGamepadLayout) && (!peripherals.hasHardwareGamepad || editGamepadLayout)
    val latestViewOnly by rememberUpdatedState(effectiveViewOnly)
    val latestHasExternalInput by rememberUpdatedState(peripherals.hasExternalMouseOrKeyboard)
    val latestNegotiatedCodec by rememberUpdatedState(negotiatedCodec)

    val audioBridge = remember { LowLatencyAudioBridge() }
    var decoder by remember { mutableStateOf<LowLatencyVideoDecoder?>(null) }

    val micPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            audioBridge.openMicIfNeeded()
            micEnabled = true
            audioBridge.setMicEnabled(true)
        }
    }

    val vibrator = remember(context) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            (context.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager)?.defaultVibrator
        } else {
            @Suppress("DEPRECATION")
            context.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
        }
    }

    DisposableEffect(Unit) {
        val hasMicPerm = ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED
        audioBridge.start(outputChannels = 2, enableMicCapture = hasMicPerm)
        client.attachGamepad(0u)
        onDispose {
            audioBridge.stop()
            decoder?.stop()
        }
    }

    LaunchedEffect(decoder) {
        val activeDec = decoder ?: return@LaunchedEffect
        launch(Dispatchers.IO) {
            while (isActive) {
                val frame = client.pollVideoFrame(16u)
                if (frame != null) {
                    val fw = frame.width.toInt()
                    val fh = frame.height.toInt()
                    if (fw > 16 && fh > 16 && (fw != videoWidth || fh != videoHeight)) {
                        withContext(Dispatchers.Main) {
                            videoWidth = fw
                            videoHeight = fh
                        }
                    }
                    activeDec.decodeAndRender(
                        payload = frame.payload,
                        timestampUs = frame.timestampUs.toLong(),
                        isIdr = frame.isIdr,
                        frameWidth = fw,
                        frameHeight = fh,
                    )
                } else {
                    delay(8)
                }
            }
        }
    }

    LaunchedEffect(Unit) {
        launch(Dispatchers.IO) {
            val micBytesScratch = ByteArray(960 * 4)
            while (isActive) {
                while (true) {
                    val pcm = client.pollAudioPcm() ?: break
                    audioBridge.writePlaybackPcmBytes(pcm.pcmF32Le, pcm.pcmF32Le.size)
                }
                client.setAecDelayMs(audioBridge.playbackBufferedMs().roundToInt())
                if (micEnabled) {
                    val micReadBytes = audioBridge.readMicPcmBytes(micBytesScratch)
                    if (micReadBytes >= 4) {
                        client.pushMicPcm(micBytesScratch.copyOf(micReadBytes))
                    }
                }
                val hap = client.pollHaptics()
                if (hap != null && vibrator != null && vibrator.hasVibrator()) {
                    val mag = maxOf(hap.lowFreqMotor.toInt(), hap.highFreqMotor.toInt())
                    val amp = ((mag / 65535f) * 255f).roundToInt().coerceIn(0, 255)
                    if (amp > 12) {
                        runCatching {
                            vibrator.vibrate(VibrationEffect.createOneShot(40L, amp))
                        }
                    }
                }
                delay(4)
            }
        }

        // Control / Collaboration / Reconnect / Permissions poll loop
        launch(Dispatchers.IO) {
            while (isActive) {
                val nextTelemetry = client.telemetrySnapshot()
                val nextPerms = client.sessionPermissions()
                val nextControlState = client.controlState()
                val nextPrivacy = client.privacyStatus().blackScreen
                val nextDisplays = client.displays()
                val nextVdId = client.activeVirtualDisplayId()
                val remoteText = client.pollRemoteClipboardText()
                val newChats = buildList { while (true) { add(client.pollChat() ?: break) } }
                val newAnns = buildList { while (true) { add(client.pollAnnotation() ?: break) } }
                val fbResps = buildList { while (true) { add(client.pollFileBrowserResponse() ?: break) } }
                val ftEvents = buildList { while (true) { add(client.pollFileTransferEvent() ?: break) } }
                val handoffEvents = buildList { while (true) { add(client.pollControlHandoffEvent() ?: break) } }
                val isDisc = client.isDisconnected()
                val discReason = if (isDisc) client.disconnectReason() else null

                var refreshRemotePath: String? = null
                val endedByUser = withContext(Dispatchers.Main) {
                    telemetry = nextTelemetry
                    hostPerms = nextPerms
                    controlState = nextControlState
                    if (!nextControlState.isController) {
                        pendingHandoff = null
                    }
                    for (hev in handoffEvents) {
                        if (hev.kind == "incoming_request") {
                            pendingHandoff = hev
                        } else if (hev.kind == "result") {
                            if (pendingHandoff?.requestId == hev.requestId) {
                                pendingHandoff = null
                            }
                            handoffBannerMsg = if (hev.approved) {
                                if (zh) "控制权已移交给 ${hev.newControllerName.ifBlank { "对端" }}"
                                else "Control transferred to ${hev.newControllerName.ifBlank { "peer" }}"
                            } else {
                                if (zh) "控制权请求未通过：${hev.reason.ifBlank { "拒绝或超时" }}"
                                else "Control request declined: ${hev.reason.ifBlank { "denied" }}"
                            }
                        }
                    }
                    privacyOn = nextPrivacy
                    activeVirtualDisplayId = nextVdId
                    if (nextDisplays.isNotEmpty()) displays = nextDisplays

                    if (!remoteText.isNullOrEmpty() && nextPerms.allowClipboard) {
                        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                        cm?.setPrimaryClip(ClipData.newPlainText("PrismLink", remoteText))
                    }

                    for (msg in newChats) {
                        chatMessages.add(msg)
                        if (chatMessages.size > 200) chatMessages.removeAt(0)
                        if (!showChatSheet) {
                            chatUnread++
                            if (msg.fromHost && settings.notificationsEnabled && settings.notifyOnChat) {
                                val sender = msg.senderName.ifBlank { if (zh) "被控端" else "Host" }
                                val title = if (zh) "来自 $sender 的消息" else "Message from $sender"
                                showClientNotification(title, msg.text.take(120), openChat = true, notifId = 4101)
                            }
                        }
                    }

                    val nowMs = System.currentTimeMillis()
                    wbStrokes.removeAll { it.isLaser && nowMs - it.createdMs > 2500L }
                    for (ann in newAnns) {
                        when (ann.action) {
                            "clear" -> wbStrokes.clear()
                            "undo" -> {
                                if (ann.strokeId > 0uL) {
                                    wbStrokes.removeAll { it.strokeId == ann.strokeId }
                                } else if (wbStrokes.isNotEmpty()) {
                                    wbStrokes.removeAt(wbStrokes.lastIndex)
                                }
                            }
                            else -> {
                                if (ann.points.isNotEmpty()) {
                                    wbStrokes.add(
                                        DrawnStroke(
                                            strokeId = ann.strokeId,
                                            isLaser = ann.action == "laser",
                                            colorArgb = ann.colorArgb,
                                            strokeWidth = ann.strokeWidth,
                                            points = ann.points.map { it.x to it.y },
                                            createdMs = nowMs,
                                        ),
                                    )
                                }
                            }
                        }
                    }

                    for (fb in fbResps) {
                        if (fb.ok) {
                            if (fb.op == "list") {
                                remotePath = fb.currentPath
                                remoteEntries = fb.entries
                                fileStatusText = null
                            } else if (fb.op == "mkdir" || fb.op == "delete") {
                                refreshRemotePath = remotePath
                            }
                        } else if (fb.error.isNotBlank()) {
                            fileStatusText = fb.error
                        }
                    }
                    for (ft in ftEvents) {
                        when (ft.status) {
                            "pending" -> pendingFileOffer = ft
                            "completed" -> {
                                activeTransfer = null
                                if (ft.direction == "download" && ft.detail.isNotBlank()) {
                                    val saved = File(ft.detail)
                                    if (saved.isFile) completedDownloadFile = saved
                                }
                                if (ft.direction == "upload") {
                                    refreshRemotePath = remotePath
                                }
                                fileStatusText = "${ft.filename}: ${if (zh) "传输完成" else "Completed"}"
                                if (settings.notificationsEnabled && settings.notifyOnFileTransfer) {
                                    val title = if (zh) "文件传输完成" else "File Transfer Complete"
                                    val body = if (ft.direction == "download") {
                                        if (zh) "已接收 ${ft.filename}" else "Received ${ft.filename}"
                                    } else {
                                        if (zh) "已发送 ${ft.filename}" else "Sent ${ft.filename}"
                                    }
                                    showClientNotification(title, body, openChat = false, notifId = 4102)
                                }
                            }
                            "failed" -> {
                                activeTransfer = null
                                fileStatusText = "${ft.filename}: ${ft.detail}"
                            }
                            else -> {
                                activeTransfer = ft
                                fileStatusText = "${ft.filename}: ${ft.bytesTransferred / 1024uL} / ${(ft.totalBytes / 1024uL).coerceAtLeast(1uL)} KB"
                            }
                        }
                    }
                    userEnded
                }

                refreshRemotePath?.let { path -> client.fileBrowserList(path) }

                if (!endedByUser && isDisc) {
                    if (discReason != null && !discReason.allowReconnect) {
                        withContext(Dispatchers.Main) {
                            if (settings.notificationsEnabled && settings.notifyOnDisconnect) {
                                val (ntitle, nbody) = when (discReason.code) {
                                    "host_shutting_down" -> Pair(
                                        if (zh) "PrismLink · 远程主机正在关机" else "PrismLink · Host Shutting Down",
                                        if (zh) "被控主机已发送关机通知，已自动断开连接" else "Host is shutting down; disconnected automatically",
                                    )
                                    "host_stopped" -> Pair(
                                        if (zh) "PrismLink · 远程主机服务已停止" else "PrismLink · Host Stopped",
                                        if (zh) "被控服务已停止，已自动断开连接" else "Host service stopped; disconnected",
                                    )
                                    else -> Pair(
                                        if (zh) "PrismLink · 远程会话已结束" else "PrismLink · Session Ended",
                                        discReason.detail.ifBlank { if (zh) "主机已结束此次会话" else "Host ended the session" },
                                    )
                                }
                                postPrismLinkNotification(context, 4103, ntitle, nbody)
                            }
                            reconnectingAttempt = 0
                            onDisconnect()
                        }
                        break
                    }
                    var recovered = false
                    for (attempt in 1..5) {
                        val abort = withContext(Dispatchers.Main) { userEnded }
                        if (abort || !isActive) break
                        withContext(Dispatchers.Main) { reconnectingAttempt = attempt }
                        delay(attempt * 1200L)
                        val newCodec = onReconnect()
                        if (newCodec != null) {
                            recovered = true
                            withContext(Dispatchers.Main) {
                                reconnectingAttempt = 0
                                decoder?.reset(newCodec)
                            }
                            client.attachGamepad(0u)
                            client.requestIdr("android-reconnected")
                            break
                        }
                    }
                    if (!recovered) {
                        val aborted = withContext(Dispatchers.Main) { userEnded }
                        if (!aborted) {
                            withContext(Dispatchers.Main) {
                                if (settings.notificationsEnabled && settings.notifyOnDisconnect) {
                                    postPrismLinkNotification(
                                        context,
                                        4103,
                                        if (zh) "PrismLink · 连接意外断开" else "PrismLink · Connection Lost",
                                        if (zh) "远控串流连接已中断且重连失败" else "Streaming session dropped after reconnect retries",
                                    )
                                }
                                reconnectingAttempt = 0
                                onDisconnect()
                            }
                            break
                        }
                    }
                }
                delay(200)
            }
        }
    }

    val videoRatio = (videoWidth.toFloat() / videoHeight.coerceAtLeast(1).toFloat()).coerceIn(0.4f, 4.0f)

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black),
        contentAlignment = Alignment.Center,
    ) {
        // Aspect-ratio locked Video Viewport + Accurate Touch/Zoom/Pan Gesture Surface
        Box(
            modifier = Modifier
                .aspectRatio(videoRatio)
                .fillMaxSize()
                .onSizeChanged { videoBoxSize = it }
                .pointerInput(touchMode, zoomScale, panOffset, videoBoxSize, effectiveViewOnly, showWhiteboard, editGamepadLayout, settings.trackpadSensitivity) {
                    if (effectiveViewOnly || showWhiteboard || editGamepadLayout) return@pointerInput
                    awaitEachGesture {
                        val firstDown = awaitFirstDown(requireUnconsumed = false)
                        val downTimeMs = System.currentTimeMillis()
                        val downPos = firstDown.position
                        var movedTotal = 0f
                        var multiTouchSeen = false
                        var lastSinglePos = downPos
                        var scrollAccumY = 0f

                        fun mapToVideoNorm(pt: Offset): Pair<Float, Float> {
                            val w = videoBoxSize.width.coerceAtLeast(1).toFloat()
                            val h = videoBoxSize.height.coerceAtLeast(1).toFloat()
                            val cx = w / 2f
                            val cy = h / 2f
                            val unzoomedX = (pt.x - cx - panOffset.x) / zoomScale + cx
                            val unzoomedY = (pt.y - cy - panOffset.y) / zoomScale + cy
                            return (unzoomedX / w).coerceIn(0f, 1f) to (unzoomedY / h).coerceIn(0f, 1f)
                        }

                        if (touchMode == TouchControlMode.DirectTouch) {
                            val (nx, ny) = mapToVideoNorm(downPos)
                            client.sendAbsoluteMouse(nx, ny, activeDisplayId.toUByte())
                        }

                        while (true) {
                            val event = awaitPointerEvent()
                            val pressed = event.changes.filter { it.pressed }
                            if (pressed.isEmpty()) break

                            if (pressed.size >= 2) {
                                multiTouchSeen = true
                                val zoomChange = event.calculateZoom()
                                val panChange = event.calculatePan()
                                if (abs(zoomChange - 1f) > 0.015f) {
                                    val nextZoom = (zoomScale * zoomChange).coerceIn(1f, 3f)
                                    zoomScale = nextZoom
                                    if (nextZoom <= 1.03f) {
                                        zoomScale = 1f
                                        panOffset = Offset.Zero
                                    } else {
                                        val maxPanX = videoBoxSize.width * (nextZoom - 1f) / 2f
                                        val maxPanY = videoBoxSize.height * (nextZoom - 1f) / 2f
                                        panOffset = Offset(
                                            (panOffset.x + panChange.x).coerceIn(-maxPanX, maxPanX),
                                            (panOffset.y + panChange.y).coerceIn(-maxPanY, maxPanY),
                                        )
                                    }
                                } else if (zoomScale > 1.03f) {
                                    // M2: Pure 2-finger pan while zoomed in
                                    val maxPanX = videoBoxSize.width * (zoomScale - 1f) / 2f
                                    val maxPanY = videoBoxSize.height * (zoomScale - 1f) / 2f
                                    panOffset = Offset(
                                        (panOffset.x + panChange.x).coerceIn(-maxPanX, maxPanX),
                                        (panOffset.y + panChange.y).coerceIn(-maxPanY, maxPanY),
                                    )
                                } else {
                                    scrollAccumY += panChange.y
                                    val steps = (scrollAccumY / 36f).toInt()
                                    if (steps != 0) {
                                        scrollAccumY -= steps * 36f
                                        client.sendScroll(0, steps.coerceIn(-12, 12).toShort())
                                    }
                                }
                                event.changes.forEach { it.consume() }
                            } else if (!multiTouchSeen) {
                                val cur = pressed.first()
                                val delta = cur.position - lastSinglePos
                                lastSinglePos = cur.position
                                movedTotal += delta.getDistance()
                                if (movedTotal > 6f) {
                                    cur.consume()
                                    if (touchMode == TouchControlMode.DirectTouch) {
                                        val (nx, ny) = mapToVideoNorm(cur.position)
                                        client.sendAbsoluteMouse(nx, ny, activeDisplayId.toUByte())
                                    } else {
                                        val sens = settings.trackpadSensitivity.coerceIn(0.5f, 3.0f)
                                        val dx = (delta.x * sens).roundToInt().coerceIn(-32767, 32767).toShort()
                                        val dy = (delta.y * sens).roundToInt().coerceIn(-32767, 32767).toShort()
                                        if (dx != 0.toShort() || dy != 0.toShort()) {
                                            client.sendRelativeMouse(dx, dy)
                                        }
                                    }
                                }
                            }
                        }

                        if (!multiTouchSeen && movedTotal <= 12f) {
                            val elapsed = System.currentTimeMillis() - downTimeMs
                            if (touchMode == TouchControlMode.DirectTouch) {
                                val (nx, ny) = mapToVideoNorm(downPos)
                                client.sendAbsoluteMouse(nx, ny, activeDisplayId.toUByte())
                            }
                            if (elapsed >= 420L) {
                                client.sendMouseButton(3u, true)
                                client.sendMouseButton(3u, false)
                            } else {
                                client.sendMouseButton(1u, true)
                                client.sendMouseButton(1u, false)
                            }
                        }
                    }
                },
        ) {
            AndroidView(
                modifier = Modifier
                    .fillMaxSize()
                    .graphicsLayer(
                        scaleX = zoomScale,
                        scaleY = zoomScale,
                        translationX = panOffset.x,
                        translationY = panOffset.y,
                    ),
                factory = { ctx ->
                    SurfaceView(ctx).apply {
                        isFocusable = true
                        isFocusableInTouchMode = true
                        setOnCapturedPointerListener { _: View, event: MotionEvent ->
                            if (latestViewOnly) return@setOnCapturedPointerListener false
                            when (event.actionMasked) {
                                MotionEvent.ACTION_MOVE -> {
                                    val dx = event.x.roundToInt().coerceIn(-32767, 32767).toShort()
                                    val dy = event.y.roundToInt().coerceIn(-32767, 32767).toShort()
                                    if (dx != 0.toShort() || dy != 0.toShort()) {
                                        client.sendRelativeMouse(dx, dy)
                                    }
                                    true
                                }
                                MotionEvent.ACTION_BUTTON_PRESS -> {
                                    val btn: UByte = when (event.actionButton) {
                                        MotionEvent.BUTTON_SECONDARY -> 3u
                                        MotionEvent.BUTTON_TERTIARY -> 2u
                                        else -> 1u
                                    }
                                    client.sendMouseButton(btn, true)
                                    true
                                }
                                MotionEvent.ACTION_BUTTON_RELEASE -> {
                                    val btn: UByte = when (event.actionButton) {
                                        MotionEvent.BUTTON_SECONDARY -> 3u
                                        MotionEvent.BUTTON_TERTIARY -> 2u
                                        else -> 1u
                                    }
                                    client.sendMouseButton(btn, false)
                                    true
                                }
                                MotionEvent.ACTION_SCROLL -> {
                                    val vx = event.getAxisValue(MotionEvent.AXIS_HSCROLL).roundToInt().toShort()
                                    val vy = event.getAxisValue(MotionEvent.AXIS_VSCROLL).roundToInt().toShort()
                                    if (vx != 0.toShort() || vy != 0.toShort()) {
                                        client.sendScroll(vx, vy)
                                    }
                                    true
                                }
                                else -> false
                            }
                        }
                        holder.addCallback(object : SurfaceHolder.Callback {
                            override fun surfaceCreated(h: SurfaceHolder) {
                                val dec = LowLatencyVideoDecoder(
                                    surface = h.surface,
                                    codecName = latestNegotiatedCodec,
                                    initialWidth = videoWidth,
                                    initialHeight = videoHeight,
                                    onRequestIdr = { reason -> client.requestIdr(reason) },
                                )
                                dec.start()
                                decoder = dec
                                client.requestIdr("android-surface-ready")
                                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && latestHasExternalInput) {
                                    requestFocus()
                                    requestPointerCapture()
                                }
                            }

                            override fun surfaceChanged(h: SurfaceHolder, f: Int, w: Int, ht: Int) {}
                            override fun surfaceDestroyed(h: SurfaceHolder) {
                                decoder?.stop()
                                decoder = null
                            }
                        })
                    }
                },
            )

            // Transparent Whiteboard & Laser Pointer Canvas aligned to fitted video frame
            Canvas(
                modifier = Modifier
                    .fillMaxSize()
                    .then(
                        if (showWhiteboard && !effectiveViewOnly) {
                            Modifier.pointerInput(wbLaserMode, wbColorIdx, activeDisplayId, videoBoxSize) {
                                detectDragGestures(
                                    onDragStart = { offset ->
                                        val w = videoBoxSize.width.coerceAtLeast(1).toFloat()
                                        val h = videoBoxSize.height.coerceAtLeast(1).toFloat()
                                        wbActivePts = listOf((offset.x / w).coerceIn(0f, 1f) to (offset.y / h).coerceIn(0f, 1f))
                                    },
                                    onDrag = { change, _ ->
                                        change.consume()
                                        val w = videoBoxSize.width.coerceAtLeast(1).toFloat()
                                        val h = videoBoxSize.height.coerceAtLeast(1).toFloat()
                                        val pt = (change.position.x / w).coerceIn(0f, 1f) to (change.position.y / h).coerceIn(0f, 1f)
                                        if (wbActivePts.size < 300) {
                                            wbActivePts = wbActivePts + pt
                                        }
                                    },
                                    onDragEnd = {
                                        val pts = wbActivePts
                                        wbActivePts = emptyList()
                                        if (pts.isNotEmpty()) {
                                            val sid = wbNextStrokeId++
                                            val col = wbColors[wbColorIdx]
                                            val sw = if (wbLaserMode) 6f else 3.5f
                                            wbStrokes.add(
                                                DrawnStroke(sid, wbLaserMode, col, sw, pts, System.currentTimeMillis()),
                                            )
                                            client.sendAnnotation(
                                                AndroidAnnotationEvent(
                                                    strokeId = sid,
                                                    action = if (wbLaserMode) "laser" else "stroke",
                                                    displayId = activeDisplayId.toUInt(),
                                                    colorArgb = col,
                                                    strokeWidth = sw,
                                                    points = pts.map { (x, y) -> AndroidAnnotationPoint(x, y) },
                                                    fromHost = false,
                                                ),
                                            )
                                        }
                                    },
                                )
                            }
                        } else {
                            Modifier
                        },
                    ),
            ) {
                fun drawPoly(pts: List<Pair<Float, Float>>, color: Color, widthPx: Float) {
                    if (pts.isEmpty()) return
                    if (pts.size == 1) {
                        drawCircle(color, radius = widthPx * 1.6f, center = Offset(pts[0].first * size.width, pts[0].second * size.height))
                    } else {
                        val path = Path().apply {
                            moveTo(pts[0].first * size.width, pts[0].second * size.height)
                            for (i in 1 until pts.size) {
                                lineTo(pts[i].first * size.width, pts[i].second * size.height)
                            }
                        }
                        drawPath(path, color = color, style = Stroke(width = widthPx, cap = StrokeCap.Round, join = StrokeJoin.Round))
                    }
                }
                val nowMs = System.currentTimeMillis()
                for (s in wbStrokes) {
                    val alpha = if (s.isLaser) (1f - (nowMs - s.createdMs) / 2500f).coerceIn(0f, 1f) else 0.92f
                    drawPoly(s.points, Color(s.colorArgb.toInt()).copy(alpha = alpha), s.strokeWidth * 2f)
                }
                if (wbActivePts.isNotEmpty()) {
                    drawPoly(wbActivePts, Color(wbColors[wbColorIdx].toInt()), if (wbLaserMode) 12f else 7f)
                }
            }
        }

        if (effectiveShowGamepad) {
            VirtualGamepadOverlay(
                profile = activeLayout,
                profiles = layoutProfiles,
                editMode = editGamepadLayout,
                zh = zh,
                onProfileChange = { updated ->
                    layoutProfiles = layoutProfiles.map { if (it.id == updated.id) updated else it }
                    GamepadLayoutStore.save(layoutPrefs, layoutProfiles, activeLayoutId)
                },
                onSwitchProfile = { newId ->
                    activeLayoutId = newId
                    GamepadLayoutStore.save(layoutPrefs, layoutProfiles, activeLayoutId)
                },
                onResetProfile = {
                    val defaults = GamepadLayoutStore.defaultProfiles()
                    val reset = defaults.firstOrNull { it.id == activeLayout.id } ?: GamepadLayoutStore.defaultStandardProfile()
                    layoutProfiles = layoutProfiles.map { if (it.id == activeLayout.id) reset else it }
                    GamepadLayoutStore.save(layoutPrefs, layoutProfiles, activeLayoutId)
                },
                onExitEditMode = { editGamepadLayout = false },
                onGamepadState = { btns, lx, ly, rx, ry, lt, rt ->
                    if (!effectiveViewOnly && hostPerms.allowGamepad) {
                        client.sendGamepadState(0u, btns, lx, ly, rx, ry, lt, rt)
                    }
                },
                onSendPcKey = { hid, pressed ->
                    if (!effectiveViewOnly) client.sendKey(hid, pressed)
                },
            )
        }

        // Top Telemetry Pill with vector status dot
        Row(
            modifier = Modifier
                .align(Alignment.TopCenter)
                .displayCutoutPadding()
                .padding(top = 8.dp)
                .clip(RoundedCornerShape(999.dp))
                .background(colors.hudGlass)
                .border(1.dp, colors.hairlineBorder, RoundedCornerShape(999.dp))
                .padding(horizontal = 12.dp, vertical = 5.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (reconnectingAttempt > 0) {
                Box(modifier = Modifier.size(7.dp).clip(CircleShape).background(colors.statusDerp))
                Text(
                    text = if (zh) "重连中 ($reconnectingAttempt/5)…" else "Reconnecting ($reconnectingAttempt/5)…",
                    color = colors.statusDerp,
                    fontSize = 11.sp,
                    fontFamily = FontFamily.Monospace,
                )
            } else {
                telemetry?.let { t ->
                    val lc = linkBadgeTint(t.linkLabel, colors)
                    Box(modifier = Modifier.size(7.dp).clip(CircleShape).background(lc))
                    Text(
                        text = t.linkLabel,
                        color = lc,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.SemiBold,
                        fontFamily = FontFamily.Monospace,
                    )
                    Text(
                        text = "${"%.1f".format(t.rttMs)}ms · ${"%.0f".format(t.fps)} FPS · ${"%.1f".format(t.bitrateMbps)} Mbps",
                        color = colors.textPrimary,
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
            }
            val cs = controlState
            if (cs != null && !cs.isController) {
                Text(
                    text = if (zh) "观看中" else "OBSERVER",
                    color = colors.statusDerp,
                    fontSize = 10.5.sp,
                    fontWeight = FontWeight.Bold,
                )
                if (cs.handoffAvailable) {
                    Text(
                        text = if (cs.controllerSessionId == 0uL) {
                            if (zh) "接管控制" else "Take Control"
                        } else {
                            if (zh) "请求控制" else "Request"
                        },
                        color = colors.accentPrimary,
                        fontSize = 10.5.sp,
                        fontWeight = FontWeight.Bold,
                        modifier = Modifier.clickable {
                            scope.launch(Dispatchers.IO) { client.requestControlHandoff("") }
                            handoffBannerMsg = if (zh) "已发送控制权请求…" else "Control request sent…"
                        },
                    )
                }
            } else if (cs != null && cs.observerCount > 0u) {
                Text(
                    text = if (zh) "控端(+${cs.observerCount})" else "CTRL(+${cs.observerCount})",
                    color = colors.accentPrimary,
                    fontSize = 10.5.sp,
                    fontWeight = FontWeight.Bold,
                )
            } else if (hostPerms.viewOnly) {
                Text(
                    text = if (zh) "仅观看" else "VIEW",
                    color = colors.statusDerp,
                    fontSize = 10.5.sp,
                    fontWeight = FontWeight.Bold,
                )
            }
            if (zoomScale > 1.05f) {
                Text(
                    text = "${"%.1f".format(zoomScale)}×",
                    color = colors.accentPrimary,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    fontFamily = FontFamily.Monospace,
                    modifier = Modifier.clickable {
                        zoomScale = 1f
                        panOffset = Offset.Zero
                    },
                )
            }
        }

        // Control Handoff Approval Dialog for active Android controller
        pendingHandoff?.let { req ->
            AlertDialog(
                onDismissRequest = {},
                title = {
                    Text(if (zh) "控制权接管请求" else "Control Handoff Request")
                },
                text = {
                    Text(
                        if (zh) {
                            "「${req.requesterName.ifBlank { "其他客户端" }}」请求接管此主机的远程控制权（25 秒未响应将自动拒绝）。"
                        } else {
                            "${req.requesterName.ifBlank { "Another client" }} is requesting control of this host (auto-denies after 25s)."
                        },
                    )
                },
                confirmButton = {
                    TextButton(
                        onClick = {
                            val rid = req.requestId
                            pendingHandoff = null
                            scope.launch(Dispatchers.IO) {
                                client.respondControlHandoff(rid, true, "approved")
                            }
                        },
                    ) {
                        Text(if (zh) "同意移交" else "Approve")
                    }
                },
                dismissButton = {
                    TextButton(
                        onClick = {
                            val rid = req.requestId
                            pendingHandoff = null
                            scope.launch(Dispatchers.IO) {
                                client.respondControlHandoff(rid, false, "denied")
                            }
                        },
                    ) {
                        Text(if (zh) "拒绝" else "Deny")
                    }
                },
            )
        }

        handoffBannerMsg?.let { msg ->
            LaunchedEffect(msg) {
                delay(3500)
                if (handoffBannerMsg == msg) handoffBannerMsg = null
            }
            Surface(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .displayCutoutPadding()
                    .padding(top = 44.dp),
                shape = RoundedCornerShape(999.dp),
                color = colors.hudGlass,
                border = androidx.compose.foundation.BorderStroke(1.dp, colors.accentPrimary),
            ) {
                Text(
                    text = msg,
                    color = colors.textPrimary,
                    fontSize = 11.5.sp,
                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 5.dp),
                )
            }
        }

        // Whiteboard Mini Toolstrip
        if (showWhiteboard) {
            Row(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .displayCutoutPadding()
                    .padding(top = 46.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(colors.hudGlass)
                    .border(1.dp, colors.accentPrimary, RoundedCornerShape(12.dp))
                    .padding(horizontal = 10.dp, vertical = 6.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TextButton(onClick = { wbLaserMode = !wbLaserMode }) {
                    Text(if (wbLaserMode) (if (zh) "激光笔" else "Laser") else (if (zh) "画笔" else "Pen"), fontSize = 11.5.sp)
                }
                wbColors.forEachIndexed { idx, argb ->
                    Box(
                        modifier = Modifier
                            .size(20.dp)
                            .clip(CircleShape)
                            .background(Color(argb.toInt()))
                            .border(if (wbColorIdx == idx) 2.dp else 1.dp, Color.White, CircleShape)
                            .clickable { wbColorIdx = idx },
                    )
                }
                IconButton(
                    modifier = Modifier.size(32.dp),
                    onClick = {
                        val last = wbStrokes.removeLastOrNull()
                        client.sendAnnotation(
                            AndroidAnnotationEvent(
                                strokeId = last?.strokeId ?: 0uL,
                                action = "undo",
                                displayId = activeDisplayId.toUInt(),
                                colorArgb = 0u,
                                strokeWidth = 0f,
                                points = emptyList(),
                                fromHost = false,
                            ),
                        )
                    },
                ) {
                    Icon(PrismIcons.Undo, contentDescription = if (zh) "撤销" else "Undo", tint = colors.textPrimary, modifier = Modifier.size(16.dp))
                }
                IconButton(
                    modifier = Modifier.size(32.dp),
                    onClick = {
                        wbStrokes.clear()
                        client.sendAnnotation(
                            AndroidAnnotationEvent(0uL, "clear", activeDisplayId.toUInt(), 0u, 0f, emptyList(), false),
                        )
                    },
                ) {
                    Icon(PrismIcons.Trash, contentDescription = if (zh) "清屏" else "Clear", tint = colors.statusDanger, modifier = Modifier.size(16.dp))
                }
                IconButton(modifier = Modifier.size(32.dp), onClick = { showWhiteboard = false }) {
                    Icon(PrismIcons.Close, contentDescription = if (zh) "关闭" else "Close", tint = colors.textSecondary, modifier = Modifier.size(16.dp))
                }
            }
        }

        FloatingControlOrb(
            zh = zh,
            touchMode = touchMode,
            onToggleTouchMode = {
                touchMode = if (touchMode == TouchControlMode.Trackpad) TouchControlMode.DirectTouch else TouchControlMode.Trackpad
            },
            showGamepad = effectiveShowGamepad,
            onToggleGamepad = { showGamepadManual = !showGamepadManual },
            editGamepadLayout = editGamepadLayout,
            onToggleEditGamepadLayout = {
                if (!editGamepadLayout) showGamepadManual = true
                editGamepadLayout = !editGamepadLayout
            },
            micEnabled = micEnabled,
            onToggleMic = {
                if (!micEnabled) {
                    val hasPerm = ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) ==
                        PackageManager.PERMISSION_GRANTED
                    if (!hasPerm) {
                        micPermLauncher.launch(Manifest.permission.RECORD_AUDIO)
                        return@FloatingControlOrb
                    }
                    audioBridge.openMicIfNeeded()
                }
                micEnabled = !micEnabled
                audioBridge.setMicEnabled(micEnabled)
            },
            showPcKeyboard = showPcKeyboard,
            onTogglePcKeyboard = { showPcKeyboard = !showPcKeyboard },
            onToggleKeyboardDictation = { showDictationBar = !showDictationBar },
            onPushClipboard = {
                if (!hostPerms.allowClipboard) return@FloatingControlOrb
                val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                val txt = cm?.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString()
                if (!txt.isNullOrEmpty()) client.sendClipboardText(txt)
            },
            showWhiteboard = showWhiteboard,
            onToggleWhiteboard = { showWhiteboard = !showWhiteboard },
            chatUnread = chatUnread,
            onOpenChat = {
                chatUnread = 0
                showChatSheet = true
            },
            onOpenFiles = {
                showFilesSheet = true
                client.fileBrowserList(remotePath)
            },
            onOpenControls = { showControlsSheet = true },
            onSendEscape = {
                if (!effectiveViewOnly) {
                    client.sendKey(0x29u, true)
                    client.sendKey(0x29u, false)
                }
            },
            onDisconnect = {
                userEnded = true
                onDisconnect()
            },
        )

        if (streamToastTitle != null) {
            Row(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .statusBarsPadding()
                    .displayCutoutPadding()
                    .padding(top = 12.dp, start = 16.dp, end = 16.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(colors.hudGlass)
                    .border(1.dp, colors.accentPrimary.copy(alpha = 0.7f), RoundedCornerShape(14.dp))
                    .clickable {
                        if (streamToastOpenChat) {
                            chatUnread = 0
                            showChatSheet = true
                        }
                        streamToastTitle = null
                    }
                    .padding(horizontal = 14.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Column(modifier = Modifier.widthIn(max = 260.dp)) {
                    Text(
                        text = streamToastTitle.orEmpty(),
                        color = colors.textPrimary,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                    )
                    if (streamToastBody.isNotBlank()) {
                        Text(
                            text = streamToastBody,
                            color = colors.textSecondary,
                            fontSize = 11.5.sp,
                            maxLines = 2,
                        )
                    }
                }
                IconButton(
                    onClick = { streamToastTitle = null },
                    modifier = Modifier.size(22.dp),
                ) {
                    Icon(
                        PrismIcons.Close,
                        contentDescription = if (zh) "关闭提醒" else "Dismiss",
                        tint = colors.textMuted,
                        modifier = Modifier.size(14.dp),
                    )
                }
            }
        }

        if (showPcKeyboard) {
            PcVirtualKeyboardBar(
                onSendKey = { usage, pressed -> if (!effectiveViewOnly) client.sendKey(usage, pressed) },
                onSendText = { text -> if (!effectiveViewOnly) client.sendAsrText(text) },
                onClose = { showPcKeyboard = false },
                zh = zh,
                modifier = Modifier.align(Alignment.BottomCenter),
            )
        }

        if (showDictationBar) {
            Row(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .displayCutoutPadding()
                    .imePadding()
                    .padding(14.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(colors.cardSurface)
                    .border(1.dp, colors.accentPrimary, RoundedCornerShape(14.dp))
                    .padding(10.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedTextField(
                    value = dictationText,
                    onValueChange = { dictationText = it },
                    placeholder = { Text(if (zh) "输入或语音听写 UTF-8 注入焦点…" else "Type or dictate UTF-8…") },
                    singleLine = true,
                    modifier = Modifier.widthIn(min = 200.dp, max = 340.dp),
                )
                Button(
                    enabled = !effectiveViewOnly,
                    onClick = {
                        if (dictationText.isNotEmpty()) {
                            client.sendAsrText(dictationText)
                            dictationText = ""
                        }
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
                ) {
                    Text(if (zh) "注入" else "Inject")
                }
                IconButton(onClick = { showDictationBar = false }) {
                    Icon(PrismIcons.Close, contentDescription = if (zh) "关闭" else "Close", tint = colors.textSecondary, modifier = Modifier.size(18.dp))
                }
            }
        }

        // Back-Gesture Disconnect Confirmation Dialog
        if (showDisconnectConfirm) {
            AlertDialog(
                onDismissRequest = { showDisconnectConfirm = false },
                containerColor = colors.cardSurface,
                titleContentColor = colors.textPrimary,
                textContentColor = colors.textSecondary,
                title = { Text(if (zh) "断开当前远控连接？" else "Disconnect Remote Session?") },
                text = { Text(if (zh) "将返回设备列表，您可以随时重新连接。" else "You will return to the Devices screen.") },
                confirmButton = {
                    Button(
                        onClick = {
                            showDisconnectConfirm = false
                            userEnded = true
                            onDisconnect()
                        },
                        colors = ButtonDefaults.buttonColors(containerColor = colors.statusDanger, contentColor = Color.White),
                    ) {
                        Text(if (zh) "断开连接" else "Disconnect")
                    }
                },
                dismissButton = {
                    TextButton(onClick = { showDisconnectConfirm = false }) {
                        Text(if (zh) "继续串流" else "Stay")
                    }
                },
            )
        }

        // M2 Unsolicited Incoming File Offer Prompt
        pendingFileOffer?.let { offer ->
            AlertDialog(
                onDismissRequest = {
                    client.respondIncomingFileOffer(offer.transferId, false)
                    pendingFileOffer = null
                },
                containerColor = colors.cardSurface,
                titleContentColor = colors.textPrimary,
                textContentColor = colors.textSecondary,
                title = { Text(if (zh) "接收远端推送的文件？" else "Accept Incoming File?") },
                text = {
                    Text("${offer.filename} (${(offer.totalBytes / 1024uL).coerceAtLeast(1uL)} KB)")
                },
                confirmButton = {
                    Button(
                        onClick = {
                            client.respondIncomingFileOffer(offer.transferId, true)
                            pendingFileOffer = null
                        },
                        colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
                    ) {
                        Text(if (zh) "接收保存" else "Accept")
                    }
                },
                dismissButton = {
                    TextButton(
                        onClick = {
                            client.respondIncomingFileOffer(offer.transferId, false)
                            pendingFileOffer = null
                        },
                    ) {
                        Text(if (zh) "拒绝" else "Decline")
                    }
                },
            )
        }

        // Frosted ModalBottomSheet 1: Session Chat
        if (showChatSheet) {
            val chatSheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
            val timeFmt = remember { SimpleDateFormat("HH:mm", Locale.getDefault()) }
            ModalBottomSheet(
                onDismissRequest = { showChatSheet = false },
                sheetState = chatSheetState,
                containerColor = colors.cardSurface,
                contentColor = colors.textPrimary,
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .navigationBarsPadding()
                        .imePadding()
                        .padding(horizontal = 18.dp, vertical = 6.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Text(
                        text = if (zh) "会话文字聊天" else "Session Chat",
                        fontSize = 16.sp,
                        fontWeight = FontWeight.Bold,
                    )
                    LazyColumn(
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 120.dp, max = 260.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        if (chatMessages.isEmpty()) {
                            item {
                                Text(
                                    text = if (zh) "暂无聊天消息" else "No messages yet",
                                    color = colors.textMuted,
                                    fontSize = 13.sp,
                                )
                            }
                        }
                        items(chatMessages) { m ->
                            val align = if (m.fromHost) Alignment.Start else Alignment.End
                            Column(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalAlignment = align,
                            ) {
                                Column(
                                    modifier = Modifier
                                        .widthIn(max = 320.dp)
                                        .clip(RoundedCornerShape(12.dp))
                                        .background(if (m.fromHost) colors.elevatedSurface else colors.accentSoft)
                                        .padding(horizontal = 12.dp, vertical = 8.dp),
                                    verticalArrangement = Arrangement.spacedBy(2.dp),
                                ) {
                                    Text(
                                        text = "${m.senderName} · ${timeFmt.format(Date(m.timestampUnix.toLong() * 1000L))}",
                                        color = colors.textMuted,
                                        fontSize = 10.5.sp,
                                    )
                                    Text(text = m.text, color = colors.textPrimary, fontSize = 13.sp)
                                }
                            }
                        }
                    }
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        OutlinedTextField(
                            value = chatDraft,
                            onValueChange = { chatDraft = it },
                            placeholder = { Text(if (zh) "输入消息…" else "Message…") },
                            singleLine = true,
                            modifier = Modifier.weight(1f),
                        )
                        Button(
                            enabled = chatDraft.isNotBlank(),
                            onClick = {
                                val sent = client.sendChat(chatDraft.trim())
                                if (sent != null) chatMessages.add(sent)
                                chatDraft = ""
                            },
                            colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
                        ) {
                            Icon(PrismIcons.Send, contentDescription = if (zh) "发送" else "Send", modifier = Modifier.size(16.dp))
                        }
                    }
                    Spacer(modifier = Modifier.height(6.dp))
                }
            }
        }

        // Frosted ModalBottomSheet 2: Remote File Browser + Upload + Download Export
        if (showFilesSheet) {
            val filesSheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
            ModalBottomSheet(
                onDismissRequest = { showFilesSheet = false },
                sheetState = filesSheetState,
                containerColor = colors.cardSurface,
                contentColor = colors.textPrimary,
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .navigationBarsPadding()
                        .imePadding()
                        .padding(horizontal = 18.dp, vertical = 6.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = if (zh) "远端文件浏览器" else "Remote Files",
                                fontSize = 16.sp,
                                fontWeight = FontWeight.Bold,
                            )
                            Text(
                                text = "/$remotePath",
                                color = colors.textMuted,
                                fontSize = 11.5.sp,
                                fontFamily = FontFamily.Monospace,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            OutlinedButton(
                                enabled = !effectiveViewOnly && hostPerms.allowFileTransfer,
                                onClick = { uploadPicker.launch(arrayOf("*/*")) },
                                contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                            ) {
                                Icon(PrismIcons.Upload, contentDescription = null, modifier = Modifier.size(14.dp))
                                Spacer(modifier = Modifier.width(4.dp))
                                Text(if (zh) "上传" else "Upload", fontSize = 12.sp)
                            }
                            IconButton(onClick = { client.fileBrowserList(remotePath) }) {
                                Icon(PrismIcons.Refresh, contentDescription = if (zh) "刷新" else "Refresh", tint = colors.textSecondary, modifier = Modifier.size(18.dp))
                            }
                        }
                    }

                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                        if (remotePath.isNotEmpty()) {
                            OutlinedButton(
                                onClick = {
                                    val parent = remotePath.substringBeforeLast('/', "")
                                    client.fileBrowserList(parent)
                                },
                                contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                            ) {
                                Text("..", fontFamily = FontFamily.Monospace)
                            }
                        }
                        OutlinedTextField(
                            value = newFolderName,
                            onValueChange = { newFolderName = it },
                            placeholder = { Text(if (zh) "新建目录名" else "New folder") },
                            singleLine = true,
                            modifier = Modifier.weight(1f),
                        )
                        Button(
                            enabled = newFolderName.isNotBlank() && !effectiveViewOnly,
                            onClick = {
                                val name = newFolderName.trim().trim('/')
                                if (name.isNotEmpty()) {
                                    val target = if (remotePath.isEmpty()) name else "$remotePath/$name"
                                    client.fileBrowserMkdir(target)
                                    newFolderName = ""
                                }
                            },
                            colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
                        ) {
                            Text(if (zh) "新建" else "Mkdir", fontSize = 12.sp)
                        }
                    }

                    activeTransfer?.let { tx ->
                        val frac = if (tx.totalBytes > 0uL) {
                            (tx.bytesTransferred.toFloat() / tx.totalBytes.toFloat()).coerceIn(0f, 1f)
                        } else {
                            0f
                        }
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(colors.elevatedSurface)
                                .padding(horizontal = 10.dp, vertical = 8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                Text(tx.filename, fontSize = 12.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                LinearProgressIndicator(progress = { frac }, modifier = Modifier.fillMaxWidth())
                            }
                            TextButton(onClick = {
                                client.cancelFileTransfer(tx.transferId)
                                activeTransfer = null
                            }) {
                                Text(if (zh) "取消" else "Cancel", color = colors.statusDanger, fontSize = 11.5.sp)
                            }
                        }
                    }

                    fileStatusText?.let { status ->
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(status, color = colors.accentPrimary, fontSize = 12.sp, modifier = Modifier.weight(1f))
                            completedDownloadFile?.let { dl ->
                                OutlinedButton(
                                    onClick = { exportPicker.launch(dl.name) },
                                    contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                                ) {
                                    Icon(PrismIcons.Share, contentDescription = null, modifier = Modifier.size(13.dp))
                                    Spacer(modifier = Modifier.width(4.dp))
                                    Text(if (zh) "另存导出" else "Save Copy", fontSize = 11.5.sp)
                                }
                            }
                        }
                    }

                    LazyColumn(
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 120.dp, max = 260.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        items(remoteEntries, key = { it.relPath }) { ent ->
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(colors.elevatedSurface)
                                    .clickable(enabled = ent.isDir) { client.fileBrowserList(ent.relPath) }
                                    .padding(horizontal = 10.dp, vertical = 8.dp),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Row(
                                    modifier = Modifier.weight(1f),
                                    horizontalArrangement = Arrangement.spacedBy(9.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Icon(
                                        imageVector = if (ent.isDir) PrismIcons.Folder else PrismIcons.File,
                                        contentDescription = null,
                                        tint = if (ent.isDir) colors.statusDerp else colors.textSecondary,
                                        modifier = Modifier.size(18.dp),
                                    )
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(
                                            text = ent.name,
                                            color = colors.textPrimary,
                                            fontSize = 13.sp,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        if (!ent.isDir) {
                                            Text(
                                                text = "${(ent.sizeBytes / 1024uL).coerceAtLeast(1uL)} KB",
                                                color = colors.textMuted,
                                                fontSize = 11.sp,
                                                fontFamily = FontFamily.Monospace,
                                            )
                                        }
                                    }
                                }
                                Row(horizontalArrangement = Arrangement.spacedBy(2.dp), verticalAlignment = Alignment.CenterVertically) {
                                    if (!ent.isDir) {
                                        IconButton(
                                            enabled = hostPerms.allowFileTransfer,
                                            onClick = { client.fileBrowserDownload(ent.relPath) },
                                            modifier = Modifier.size(36.dp),
                                        ) {
                                            Icon(PrismIcons.Download, contentDescription = if (zh) "下载" else "Download", tint = colors.accentPrimary, modifier = Modifier.size(17.dp))
                                        }
                                    }
                                    val armed = confirmDeletePath == ent.relPath
                                    TextButton(
                                        enabled = !effectiveViewOnly,
                                        onClick = {
                                            if (!armed) {
                                                confirmDeletePath = ent.relPath
                                            } else {
                                                confirmDeletePath = null
                                                client.fileBrowserDelete(ent.relPath)
                                            }
                                        },
                                    ) {
                                        if (armed) {
                                            Text(if (zh) "确认?" else "Sure?", color = colors.statusDanger, fontSize = 11.sp)
                                        } else {
                                            Icon(PrismIcons.Trash, contentDescription = if (zh) "删除" else "Delete", tint = colors.statusDanger, modifier = Modifier.size(16.dp))
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Spacer(modifier = Modifier.height(6.dp))
                }
            }
        }

        // Frosted ModalBottomSheet 3: Displays, Virtual Display, Host Mute, Privacy, Special Keys & Power
        if (showControlsSheet) {
            val ctrlSheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
            ModalBottomSheet(
                onDismissRequest = {
                    confirmPowerAction = null
                    showControlsSheet = false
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
                                        activeDisplayId = d.displayId.toInt()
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
                                val existingVd = activeVirtualDisplayId
                                if (existingVd != null) {
                                    client.destroyVirtualDisplay(existingVd)
                                } else {
                                    client.createVirtualDisplay(settings.width.toUInt(), settings.height.toUInt(), settings.fps.toUInt())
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
                            onClick = {
                                hostAudioMuted = !hostAudioMuted
                                client.setHostAudioMute(hostAudioMuted)
                            },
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
                                enabled = !effectiveViewOnly && hostPerms.allowRemotePower,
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
    }
}

private const val PRISMLINK_NOTIF_CHANNEL_ID = "prismlink_events"

private fun postPrismLinkNotification(
    context: Context,
    notifId: Int,
    title: String,
    body: String,
) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
        ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
    ) {
        return
    }
    val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
    if (nm.getNotificationChannel(PRISMLINK_NOTIF_CHANNEL_ID) == null) {
        val ch = NotificationChannel(
            PRISMLINK_NOTIF_CHANNEL_ID,
            "PrismLink Events",
            NotificationManager.IMPORTANCE_DEFAULT,
        ).apply {
            description = "PrismLink chat messages, file transfers, and session alerts"
        }
        nm.createNotificationChannel(ch)
    }
    val launchIntent = Intent(context, MainActivity::class.java).apply {
        flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
    }
    val pending = PendingIntent.getActivity(
        context,
        notifId,
        launchIntent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )
    val notif = Notification.Builder(context, PRISMLINK_NOTIF_CHANNEL_ID)
        .setSmallIcon(R.mipmap.ic_launcher)
        .setContentTitle(title)
        .setContentText(body)
        .setAutoCancel(true)
        .setContentIntent(pending)
        .build()
    runCatching { nm.notify(notifId, notif) }
}
