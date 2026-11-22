package org.prismlink.android

import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.prismlink.android.ui.FloatingControlOrb
import org.prismlink.android.ui.LocalPrismColors
import org.prismlink.android.ui.PrismLinkTheme
import org.prismlink.android.ui.VirtualGamepadOverlay
import org.prismlink.android.ui.rememberHardwarePeripheralState
import uniffi.prismlink_client_ffi.AndroidTelemetrySnapshot
import uniffi.prismlink_client_ffi.PrismLinkAndroidClient
import uniffi.prismlink_client_ffi.PrismLinkFfiError
import kotlin.math.roundToInt

enum class TouchControlMode { Trackpad, DirectTouch }

enum class AndroidScenePreset(
    val label: String,
    val codec: String,
    val width: UInt,
    val height: UInt,
    val fps: UInt,
) {
    FpsPro("FPS 竞技", "hevc", 1920u, 1080u, 120u),
    SharpOffice("Sharp 办公", "hevc", 1920u, 1080u, 60u),
    MobileSaver("移动省流", "h264", 1280u, 720u, 60u),
}

data class SavedHostItem(
    val displayName: String,
    val tcpAddr: String,
    val udpPort: Int,
    val linkBadge: String,
)

class MainActivity : ComponentActivity() {
    private val client by lazy { PrismLinkAndroidClient() }
    private val pendingDeepLink = mutableStateOf<String?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        pendingDeepLink.value = intent?.dataString
        setContent {
            PrismLinkTheme {
                PrismLinkApp(
                    client = client,
                    incomingDeepLink = pendingDeepLink.value,
                    onDeepLinkConsumed = { pendingDeepLink.value = null },
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        pendingDeepLink.value = intent.dataString
    }

    override fun onDestroy() {
        super.onDestroy()
        client.disconnect()
    }
}

@Composable
private fun PrismLinkApp(
    client: PrismLinkAndroidClient,
    incomingDeepLink: String?,
    onDeepLinkConsumed: () -> Unit,
) {
    val context = LocalContext.current
    val prefs = remember { context.getSharedPreferences("prismlink_hosts", Context.MODE_PRIVATE) }
    var hostAddr by remember { mutableStateOf(prefs.getString("last_addr", "192.168.1.100:48989") ?: "192.168.1.100:48989") }
    var hostDisplayName by remember { mutableStateOf(prefs.getString("last_name", "Linux-Desktop") ?: "Linux-Desktop") }
    var udpPort by remember { mutableStateOf(48990) }
    var pinCode by remember { mutableStateOf("") }
    var preset by remember { mutableStateOf(AndroidScenePreset.FpsPro) }
    var connectedCodec by remember { mutableStateOf<String?>(null) }
    var statusMessage by remember { mutableStateOf<String?>(null) }
    var connecting by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    fun triggerConnect(targetAddr: String, targetUdp: Int, targetPin: String, nameHint: String) {
        connecting = true
        statusMessage = null
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    client.connectLan(
                        hostTcpAddr = targetAddr.trim(),
                        udpPort = targetUdp.toUShort(),
                        pin = targetPin.trim().ifEmpty { null },
                        codec = preset.codec,
                        width = preset.width,
                        height = preset.height,
                        fps = preset.fps,
                    )
                }
            }
            connecting = false
            result.onSuccess { negotiated ->
                prefs.edit()
                    .putString("last_addr", targetAddr.trim())
                    .putString("last_name", nameHint)
                    .apply()
                connectedCodec = negotiated
            }.onFailure { err ->
                statusMessage = when (err) {
                    is PrismLinkFfiError.PinRequired ->
                        "请输入 ${err.hostName} (${err.fingerprint}) 托盘或 /admin 中的 6 位配对码"
                    else -> err.message ?: "无法连接到目标主机，请确认局域网或 Tailscale 可达"
                }
            }
        }
    }

    // Consume `prismlink://pair?v=1&...` deep-link QR scans immediately
    LaunchedEffect(incomingDeepLink) {
        val parsed = PairUriParser.parse(incomingDeepLink)
        if (parsed != null) {
            onDeepLinkConsumed()
            if (parsed.isExpired()) {
                statusMessage = "配对二维码已超过 60 秒有效期，请在被控端重新生成"
            } else {
                val ep = parsed.primaryTcpEndpoint()
                if (ep != null) {
                    hostAddr = ep
                    udpPort = parsed.udpPort
                    hostDisplayName = parsed.hostName ?: "PrismLink Host"
                    pinCode = parsed.pin ?: ""
                    if (pinCode.length == 6) {
                        triggerConnect(ep, parsed.udpPort, pinCode, hostDisplayName)
                    }
                }
            }
        }
    }

    val savedCards = remember(hostAddr, hostDisplayName, udpPort) {
        listOf(
            SavedHostItem(
                displayName = hostDisplayName,
                tcpAddr = hostAddr,
                udpPort = udpPort,
                linkBadge = if (hostAddr.startsWith("100.")) "Tailscale P2P" else "LAN 直连",
            ),
        )
    }

    if (connectedCodec == null) {
        DashboardScreen(
            savedHosts = savedCards,
            hostAddr = hostAddr,
            onHostAddrChange = { hostAddr = it },
            pinCode = pinCode,
            onPinChange = { pinCode = it.filter(Char::isDigit).take(6) },
            preset = preset,
            onPresetChange = { preset = it },
            connecting = connecting,
            statusMessage = statusMessage,
            fingerprint = remember { client.clientFingerprint() },
            onPastePairLink = {
                val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                val clip = cm?.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString()
                val parsed = PairUriParser.parse(clip)
                if (parsed != null) {
                    val ep = parsed.primaryTcpEndpoint()
                    if (ep != null) hostAddr = ep
                    udpPort = parsed.udpPort
                    hostDisplayName = parsed.hostName ?: hostDisplayName
                    pinCode = parsed.pin ?: ""
                    statusMessage = if (parsed.isExpired()) {
                        "粘贴的配对链接已过期，请在被控端刷新"
                    } else {
                        "已解析配对链接：${hostDisplayName} ($hostAddr)"
                    }
                } else {
                    statusMessage = "剪贴板中未检测到 prismlink://pair 配对链接"
                }
            },
            onConnectCard = { card ->
                triggerConnect(card.tcpAddr, card.udpPort, pinCode, card.displayName)
            },
            onConnectManual = {
                triggerConnect(hostAddr, udpPort, pinCode, hostDisplayName)
            },
        )
    } else {
        StreamScreen(
            client = client,
            negotiatedCodec = connectedCodec!!,
            onDisconnect = {
                client.disconnect()
                connectedCodec = null
            },
        )
    }
}

@Composable
private fun DashboardScreen(
    savedHosts: List<SavedHostItem>,
    hostAddr: String,
    onHostAddrChange: (String) -> Unit,
    pinCode: String,
    onPinChange: (String) -> Unit,
    preset: AndroidScenePreset,
    onPresetChange: (AndroidScenePreset) -> Unit,
    connecting: Boolean,
    statusMessage: String?,
    fingerprint: String,
    onPastePairLink: () -> Unit,
    onConnectCard: (SavedHostItem) -> Unit,
    onConnectManual: () -> Unit,
) {
    val colors = LocalPrismColors.current

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.canvasBg)
            .padding(horizontal = 24.dp, vertical = 18.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        // Minimalist Header: Brand + 3 Scene Presets + Paste Pair Link
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(28.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.accentSoft),
                    contentAlignment = Alignment.Center,
                ) {
                    Text("◆", color = colors.accentPrimary, fontWeight = FontWeight.Bold)
                }
                Column {
                    Text(
                        text = "PrismLink",
                        color = colors.textPrimary,
                        fontSize = 16.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "ID $fingerprint",
                        color = colors.textMuted,
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
            }

            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                AndroidScenePreset.entries.forEach { p ->
                    val selected = p == preset
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(8.dp))
                            .background(if (selected) colors.elevatedSurface else colors.sidebarBg)
                            .border(
                                1.dp,
                                if (selected) colors.accentPrimary else colors.hairlineBorder,
                                RoundedCornerShape(8.dp),
                            )
                            .clickable { onPresetChange(p) }
                            .padding(horizontal = 12.dp, vertical = 6.dp),
                    ) {
                        Text(
                            text = p.label,
                            color = if (selected) colors.textPrimary else colors.textSecondary,
                            fontSize = 12.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                        )
                    }
                }
                OutlinedButton(onClick = onPastePairLink) {
                    Text("粘贴配对码", fontSize = 12.sp)
                }
            }
        }

        // Minimalist 4-element Host Card Row
        LazyRow(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            items(savedHosts) { card ->
                Column(
                    modifier = Modifier
                        .width(280.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.cardSurface)
                        .border(1.dp, colors.hairlineBorder, RoundedCornerShape(12.dp))
                        .padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Text(
                        text = card.displayName,
                        color = colors.textPrimary,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(colors.statusLan.copy(alpha = 0.14f))
                            .padding(horizontal = 10.dp, vertical = 3.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(6.dp)
                                .clip(CircleShape)
                                .background(colors.statusLan),
                        )
                        Text(
                            text = card.linkBadge,
                            color = colors.statusLan,
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = preset.label,
                            color = colors.textSecondary,
                            fontSize = 11.5.sp,
                        )
                        Button(
                            enabled = !connecting,
                            onClick = { onConnectCard(card) },
                            colors = ButtonDefaults.buttonColors(
                                containerColor = colors.accentPrimary,
                                contentColor = colors.accentFg,
                            ),
                        ) {
                            Text(if (connecting) "连接中…" else "连接")
                        }
                    }
                }
            }
        }

        // Quick Pair / Direct Address + 6-Box Segmented PIN Card
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(12.dp))
                .background(colors.cardSurface)
                .border(1.dp, colors.hairlineBorder, RoundedCornerShape(12.dp))
                .padding(16.dp),
            horizontalArrangement = Arrangement.spacedBy(16.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            OutlinedTextField(
                value = hostAddr,
                onValueChange = onHostAddrChange,
                label = { Text("主机地址 (LAN / Tailscale:48989)") },
                singleLine = true,
                modifier = Modifier.weight(1.1f),
            )
            Column(
                modifier = Modifier.weight(1.1f),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text("6 位配对码（首次配对）", color = colors.textSecondary, fontSize = 11.5.sp)
                PinSixBoxAndroid(value = pinCode, onValueChange = onPinChange)
            }
            Button(
                enabled = !connecting,
                onClick = onConnectManual,
                colors = ButtonDefaults.buttonColors(
                    containerColor = colors.accentPrimary,
                    contentColor = colors.accentFg,
                ),
            ) {
                Text(if (connecting) "握手中…" else "配对并连接")
            }
        }

        if (statusMessage != null) {
            Text(
                text = statusMessage,
                color = colors.statusDerp,
                fontSize = 12.5.sp,
            )
        }
    }
}

@Composable
private fun PinSixBoxAndroid(
    value: String,
    onValueChange: (String) -> Unit,
) {
    val colors = LocalPrismColors.current
    BasicTextField(
        value = value,
        onValueChange = { raw -> onValueChange(raw.filter(Char::isDigit).take(6)) },
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
        textStyle = TextStyle(color = Color.Transparent),
        decorationBox = {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                repeat(6) { idx ->
                    val ch = value.getOrNull(idx)?.toString() ?: ""
                    Box(
                        modifier = Modifier
                            .size(width = 38.dp, height = 44.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .background(colors.sidebarBg)
                            .border(
                                1.5.dp,
                                if (ch.isNotEmpty()) colors.accentPrimary else colors.hairlineBorder,
                                RoundedCornerShape(8.dp),
                            ),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = ch,
                            color = colors.textPrimary,
                            fontSize = 18.sp,
                            fontWeight = FontWeight.Bold,
                            fontFamily = FontFamily.Monospace,
                            textAlign = TextAlign.Center,
                        )
                    }
                }
            }
        },
    )
}

@Composable
private fun StreamScreen(
    client: PrismLinkAndroidClient,
    negotiatedCodec: String,
    onDisconnect: () -> Unit,
) {
    val context = LocalContext.current
    val colors = LocalPrismColors.current
    val peripherals by rememberHardwarePeripheralState()

    var touchMode by remember { mutableStateOf(TouchControlMode.Trackpad) }
    var showGamepadManual by remember { mutableStateOf(false) }
    var gamepadAlpha by remember { mutableFloatStateOf(0.50f) }
    var micEnabled by remember { mutableStateOf(false) }
    var showDictationBar by remember { mutableStateOf(false) }
    var dictationText by remember { mutableStateOf("") }
    var telemetry by remember { mutableStateOf<AndroidTelemetrySnapshot?>(null) }

    // Automatically hide virtual touch gamepad whenever a physical controller/mouse/keyboard is attached
    val effectiveShowGamepad = showGamepadManual && !peripherals.hasHardwareGamepad

    val audioBridge = remember { LowLatencyAudioBridge() }
    var decoder by remember { mutableStateOf<LowLatencyVideoDecoder?>(null) }

    DisposableEffect(Unit) {
        audioBridge.start(outputChannels = 2, enableMicCapture = true)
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
                    activeDec.decodeAndRender(frame.payload, frame.timestampUs.toLong(), frame.isIdr)
                }
            }
        }
    }

    LaunchedEffect(Unit) {
        launch(Dispatchers.IO) {
            val micScratch = FloatArray(960)
            while (isActive) {
                while (true) {
                    val pcm = client.pollAudioPcm() ?: break
                    val arr = pcm.samples.toFloatArray()
                    audioBridge.writePlaybackPcm(arr, arr.size)
                }
                client.setAecDelayMs(audioBridge.playbackBufferedMs().roundToInt())
                val micRead = audioBridge.readMicPcm(micScratch)
                if (micRead > 0) {
                    client.pushMicPcm(micScratch.copyOf(micRead).toList())
                }
                delay(4)
            }
        }
        launch {
            while (isActive) {
                telemetry = client.telemetrySnapshot()
                delay(250)
            }
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black)
            .pointerInput(touchMode) {
                detectTapGestures(
                    onTap = {
                        client.sendMouseButton(1u, true)
                        client.sendMouseButton(1u, false)
                    },
                    onLongPress = {
                        client.sendMouseButton(3u, true)
                        client.sendMouseButton(3u, false)
                    },
                )
            }
            .pointerInput(touchMode) {
                detectDragGestures { change, dragAmount ->
                    change.consume()
                    val scale = if (touchMode == TouchControlMode.Trackpad) 1.35f else 1.0f
                    val dx = (dragAmount.x * scale).roundToInt().coerceIn(-32767, 32767).toShort()
                    val dy = (dragAmount.y * scale).roundToInt().coerceIn(-32767, 32767).toShort()
                    if (dx != 0.toShort() || dy != 0.toShort()) {
                        client.sendRelativeMouse(dx, dy)
                    }
                }
            },
    ) {
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { ctx ->
                SurfaceView(ctx).apply {
                    isFocusable = true
                    isFocusableInTouchMode = true
                    setOnCapturedPointerListener { _: View, event: MotionEvent ->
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
                                client.sendMouseButton(1u, true)
                                true
                            }
                            MotionEvent.ACTION_BUTTON_RELEASE -> {
                                client.sendMouseButton(1u, false)
                                true
                            }
                            else -> false
                        }
                    }
                    holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(h: SurfaceHolder) {
                            val dec = LowLatencyVideoDecoder(h.surface, negotiatedCodec, 1920, 1080)
                            dec.start()
                            decoder = dec
                            client.requestIdr("android-surface-ready")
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

        if (effectiveShowGamepad) {
            VirtualGamepadOverlay(
                overlayAlpha = gamepadAlpha,
                onGamepadState = { btns, lx, ly, rx, ry, lt, rt ->
                    client.sendGamepadState(0u, btns, lx, ly, rx, ry, lt, rt)
                },
            )
        }

        // Top-center slim translucent Micro-Pill
        telemetry?.let { t ->
            Row(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 10.dp)
                    .background(colors.hudGlass, RoundedCornerShape(999.dp))
                    .border(1.dp, colors.hairlineBorder, RoundedCornerShape(999.dp))
                    .padding(horizontal = 12.dp, vertical = 4.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    text = "● ${t.linkLabel}",
                    color = colors.statusLan,
                    fontSize = 11.sp,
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

        // Draggable translucent Floating Control Orb (hides virtual gamepad automatically when physical gamepad detected)
        FloatingControlOrb(
            touchMode = touchMode,
            onToggleTouchMode = {
                touchMode = if (touchMode == TouchControlMode.Trackpad) {
                    TouchControlMode.DirectTouch
                } else {
                    TouchControlMode.Trackpad
                }
            },
            showGamepad = effectiveShowGamepad,
            onToggleGamepad = { showGamepadManual = !showGamepadManual },
            micEnabled = micEnabled,
            onToggleMic = {
                micEnabled = !micEnabled
                audioBridge.setMicEnabled(micEnabled)
            },
            onToggleKeyboardDictation = { showDictationBar = !showDictationBar },
            onPushClipboard = {
                val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                val txt = cm?.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString()
                if (!txt.isNullOrEmpty()) {
                    client.sendClipboardText(txt)
                }
            },
            onSendEscape = {
                client.sendKey(0x29u, true)
                client.sendKey(0x29u, false)
            },
            onDisconnect = onDisconnect,
        )

        if (effectiveShowGamepad) {
            Row(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(bottom = 8.dp)
                    .background(colors.hudGlass, RoundedCornerShape(8.dp))
                    .padding(horizontal = 10.dp, vertical = 2.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("透明度", color = colors.textMuted, fontSize = 10.sp)
                Spacer(Modifier.width(8.dp))
                Slider(
                    value = gamepadAlpha,
                    onValueChange = { gamepadAlpha = it },
                    valueRange = 0.25f..0.9f,
                    modifier = Modifier.width(120.dp).height(24.dp),
                )
            }
        }

        if (showDictationBar) {
            Row(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(16.dp)
                    .background(colors.cardSurface, RoundedCornerShape(12.dp))
                    .border(1.dp, colors.accentPrimary, RoundedCornerShape(12.dp))
                    .padding(10.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedTextField(
                    value = dictationText,
                    onValueChange = { dictationText = it },
                    placeholder = { Text("输入或语音听写 UTF-8 注入焦点…") },
                    singleLine = true,
                    modifier = Modifier.width(300.dp),
                )
                Button(
                    onClick = {
                        if (dictationText.isNotEmpty()) {
                            client.sendAsrText(dictationText)
                            dictationText = ""
                        }
                    },
                    colors = ButtonDefaults.buttonColors(
                        containerColor = colors.accentPrimary,
                        contentColor = colors.accentFg,
                    ),
                ) {
                    Text("注入")
                }
            }
        }
    }
}
