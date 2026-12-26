package com.crackrammer.prismlink.ui.stream

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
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
import androidx.compose.runtime.saveable.rememberSaveable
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
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.LifecycleOwner
import com.crackrammer.prismlink.AndroidClientSettings
import com.crackrammer.prismlink.GamepadSource
import com.crackrammer.prismlink.HeldStreamInput
import com.crackrammer.prismlink.LocalStreamPointer
import com.crackrammer.prismlink.LowLatencyAudioBridge
import com.crackrammer.prismlink.LowLatencyVideoDecoder
import com.crackrammer.prismlink.MainActivity
import com.crackrammer.prismlink.MicCapture
import com.crackrammer.prismlink.MicResult
import com.crackrammer.prismlink.NotificationPrompt
import com.crackrammer.prismlink.StreamNetwork
import com.crackrammer.prismlink.StreamPointer
import com.crackrammer.prismlink.StreamRotation
import com.crackrammer.prismlink.TouchControlMode
import com.crackrammer.prismlink.TransferQueue
import com.crackrammer.prismlink.UploadChecks
import com.crackrammer.prismlink.canTransferFiles
import com.crackrammer.prismlink.gamepadSource
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.monitorDecoderOutput
import com.crackrammer.prismlink.notificationAccessHandled
import com.crackrammer.prismlink.notificationPrompt
import com.crackrammer.prismlink.postPrismLinkNotification
import com.crackrammer.prismlink.rememberNotificationChoice
import com.crackrammer.prismlink.remoteTouch
import com.crackrammer.prismlink.removeUpload
import com.crackrammer.prismlink.transferFailure
import com.crackrammer.prismlink.ui.FloatingControlOrb
import com.crackrammer.prismlink.ui.GamepadLayoutStore
import com.crackrammer.prismlink.ui.LocalPrismColors
import com.crackrammer.prismlink.ui.PcVirtualKeyboardBar
import com.crackrammer.prismlink.ui.PrismIcons
import com.crackrammer.prismlink.ui.StreamOptionsDialog
import com.crackrammer.prismlink.ui.VirtualControlKind
import com.crackrammer.prismlink.ui.VirtualGamepadOverlay
import com.crackrammer.prismlink.ui.label
import com.crackrammer.prismlink.ui.rememberHardwarePeripheralState
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.prismlink_client_ffi.AndroidAnnotationEvent
import uniffi.prismlink_client_ffi.AndroidAnnotationPoint
import uniffi.prismlink_client_ffi.AndroidChatMessage
import uniffi.prismlink_client_ffi.AndroidControlHandoffEvent
import uniffi.prismlink_client_ffi.AndroidControlState
import uniffi.prismlink_client_ffi.AndroidDisplayInfo
import uniffi.prismlink_client_ffi.AndroidFileEntry
import uniffi.prismlink_client_ffi.AndroidTelemetrySnapshot
import uniffi.prismlink_client_ffi.PrismLinkAndroidClient
import uniffi.prismlink_client_ffi.PrismLinkFfiException
import java.io.File
import kotlin.math.roundToInt

internal data class DrawnStroke(
    val strokeId: ULong,
    val isLaser: Boolean,
    val colorArgb: UInt,
    val strokeWidth: Float,
    val points: List<Pair<Float, Float>>,
    val createdMs: Long,
)

@Composable
internal fun StreamScreen(
    zh: Boolean,
    client: PrismLinkAndroidClient,
    settings: AndroidClientSettings,
    negotiatedCodec: String,
    onSaveGlobalSettings: (AndroidClientSettings) -> Unit,
    onModalOverlayChanged: (Boolean) -> Unit,
    onHardwarePadChanged: (Boolean) -> Unit,
    onReconnect: suspend () -> Result<String>,
    onReconnectFailed: (Throwable?) -> Unit,
    onDisconnect: () -> Unit,
) {
    val context = LocalContext.current
    val view = LocalView.current
    val colors = LocalPrismColors.current
    val scope = rememberCoroutineScope()
    val peripherals by rememberHardwarePeripheralState()
    val layoutPrefs = remember { context.getSharedPreferences("prismlink_gamepad_layout", Context.MODE_PRIVATE) }

    var sessionSettings by remember { mutableStateOf(settings) }
    val touchMode = sessionSettings.defaultTouchMode
    var showOptions by remember { mutableStateOf(false) }
    var controlsExpanded by remember { mutableStateOf(false) }
    var showGamepadManual by remember { mutableStateOf(false) }
    var editGamepadLayout by remember { mutableStateOf(false) }
    var layoutProfiles by remember { mutableStateOf(GamepadLayoutStore.load(layoutPrefs).first) }
    var activeLayoutId by remember { mutableStateOf(GamepadLayoutStore.load(layoutPrefs).second) }
    val activeLayout = layoutProfiles.firstOrNull { it.id == activeLayoutId } ?: layoutProfiles.first()

    var hostAudioMuted by remember { mutableStateOf(settings.muteHostSpeakers) }
    var showPcKeyboard by remember { mutableStateOf(false) }
    var telemetry by remember { mutableStateOf<AndroidTelemetrySnapshot?>(null) }
    var hostPerms by remember { mutableStateOf(client.sessionPermissions()) }
    var displays by remember { mutableStateOf<List<AndroidDisplayInfo>>(client.displays()) }
    var activeDisplayId by remember { mutableIntStateOf(displays.firstOrNull()?.displayId?.toInt() ?: 0) }
    var activeVirtualDisplayId by remember { mutableStateOf(client.activeVirtualDisplayId()) }
    var privacyOn by remember { mutableStateOf(false) }
    var reconnectingAttempt by remember { mutableIntStateOf(0) }
    var waitingForNetwork by remember { mutableStateOf(false) }
    val streamNetwork = remember { StreamNetwork() }
    var userEnded by remember { mutableStateOf(false) }
    var awaitingApproval by remember { mutableStateOf(false) }
    DisposableEffect(streamNetwork, client, context) {
        val stop = streamNetwork.listen(context) {
            if (!userEnded && reconnectingAttempt == 0) client.notifyNetworkChanged()
        }
        onDispose(stop)
    }
    LaunchedEffect(reconnectingAttempt) {
        awaitingApproval = false
        while (isActive && reconnectingAttempt > 0) {
            awaitingApproval = client.pendingApproval() != null
            delay(200)
        }
    }
    val audioBridge = remember { LowLatencyAudioBridge() }
    val mic = remember(audioBridge, client) {
        MicCapture(audioBridge::setMicEnabled, client::setVoiceTxActive)
    }
    fun cancelReconnect() {
        mic.stop()
        userEnded = true
        onDisconnect()
    }
    var showDisconnectConfirm by remember { mutableStateOf(false) }

    // Video aspect ratio tracking (M2 fix: never stretch 16:9 onto 20:9 phone screen!)
    var videoWidth by remember { mutableIntStateOf(settings.width.coerceAtLeast(16)) }
    var videoHeight by remember { mutableIntStateOf(settings.height.coerceAtLeast(16)) }

    // Panels: Chat / Files / Controls / Whiteboard / Incoming File Offer
    var showChatSheet by remember { mutableStateOf(false) }
    val chatMessages = remember { mutableStateListOf<AndroidChatMessage>() }
    val selfChatMessageIds = remember { mutableSetOf<ULong>() }
    var chatDraft by remember { mutableStateOf("") }
    var chatUnread by remember { mutableIntStateOf(0) }
    var streamToastTitle by remember { mutableStateOf<String?>(null) }
    var streamToastBody by remember { mutableStateOf("") }
    var streamToastOpenChat by remember { mutableStateOf(false) }
    var streamToastNonce by remember { mutableIntStateOf(0) }

    val notifPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { }

    val activity = LocalActivity.current
    StreamRotation(activity, sessionSettings.streamOrientation, videoWidth, videoHeight)
    val input = remember(client, activity) {
        (activity as? MainActivity)?.heldInput ?: HeldStreamInput(client::sendKey, client::sendMouseButton)
    }
    val focused = LocalWindowInfo.current.isWindowFocused
    val lifecycle = (activity as? LifecycleOwner)?.lifecycle
    var resumed by remember(lifecycle) { mutableStateOf(lifecycle?.currentState == Lifecycle.State.RESUMED) }
    LaunchedEffect(activity, settings) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU || activity == null) return@LaunchedEffect
        val permission = Manifest.permission.POST_NOTIFICATIONS
        val prompt = notificationPrompt(
            settings,
            handled = context.notificationAccessHandled(),
            granted = ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED,
            previouslyDenied = activity.shouldShowRequestPermissionRationale(permission),
        )
        if (prompt == NotificationPrompt.SKIP) return@LaunchedEffect
        // Persist before launching so recreation during the dialog cannot prompt again.
        context.rememberNotificationChoice()
        if (prompt == NotificationPrompt.REQUEST_ONCE) notifPermLauncher.launch(permission)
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
    var browserAvailable by remember { mutableStateOf<Boolean?>(null) }
    var uploadTarget by rememberSaveable { mutableStateOf("") }
    val transfers = remember { TransferQueue() }
    var exportingPath by rememberSaveable { mutableStateOf<String?>(null) }
    val uploadChecks = remember { UploadChecks() }
    val stagedUploads = remember { mutableMapOf<ULong, File>() }
    fun releaseUploads() {
        stagedUploads.values.forEach(::removeUpload)
        stagedUploads.clear()
        transfers.resetSession()
        uploadChecks.disconnect()
        browserAvailable = null
        remoteEntries = emptyList()
    }
    val pendingFileOffer = transfers.pending
    var fileStatusText by remember { mutableStateOf<String?>(null) }
    var newFolderName by remember { mutableStateOf("") }

    var showControlsSheet by remember { mutableStateOf(false) }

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
        showDisconnectConfirm || pendingFileOffer != null

    // M2 BackHandler: cleanly close overlays or prompt before disconnecting
    BackHandler {
        when {
            showChatSheet -> showChatSheet = false
            showFilesSheet -> showFilesSheet = false
            showControlsSheet -> showControlsSheet = false
            showPcKeyboard -> showPcKeyboard = false
            showWhiteboard -> showWhiteboard = false
            editGamepadLayout -> editGamepadLayout = false
            reconnectingAttempt > 0 -> cancelReconnect()
            else -> showDisconnectConfirm = true
        }
    }

    // M2 Upload File Picker (`OpenDocument`)
    val uploadPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
        if (uri == null) return@rememberLauncherForActivityResult
        launchStagedUpload(
            scope = scope,
            context = context,
            uri = uri,
            targetDir = uploadTarget,
            zh = zh,
            client = client,
            uploadChecks = uploadChecks,
            stagedUploads = stagedUploads,
            isConnected = { reconnectingAttempt == 0 && !client.isDisconnected() },
            onStatusChange = { fileStatusText = it },
        )
    }

    // The picker may stay open while other downloads finish.
    val exportPicker = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("*/*")) { uri: Uri? ->
        val src = exportingPath?.let { File(it) } ?: return@rememberLauncherForActivityResult
        exportingPath = null
        if (uri == null) return@rememberLauncherForActivityResult
        launchExportDownload(
            scope = scope,
            context = context,
            src = src,
            uri = uri,
            zh = zh,
            onStatusChange = { fileStatusText = it },
        )
    }

    var controlState by remember { mutableStateOf<AndroidControlState?>(null) }
    var pendingHandoff by remember { mutableStateOf<AndroidControlHandoffEvent?>(null) }
    var handoffBannerMsg by remember { mutableStateOf<String?>(null) }
    val canTransferFiles = hostPerms.canTransferFiles(controlState?.isController == true)
    val effectiveViewOnly = hostPerms.viewOnly || !hostPerms.allowKeyboardMouse || controlState?.isController != true
    val inputPaused = anyOverlayOpen || editGamepadLayout || showOptions || controlsExpanded ||
        showWhiteboard || !focused || !resumed || reconnectingAttempt > 0 || userEnded || pendingHandoff != null
    val canPoint = !effectiveViewOnly && !inputPaused
    val effectiveShowGamepad = showGamepadManual || editGamepadLayout
    val hasPadControls = activeLayout.controls.any {
        it.visible && it.kind != VirtualControlKind.PC_KEY && it.kind != VirtualControlKind.MOUSE_BUTTON
    }
    // The physical pad and the overlay share one local slot. Rebind on a
    // successful reconnect even when Compose coalesces the intermediate state.
    var streamSession by remember { mutableIntStateOf(0) }
    val isAndroidHost = remember(negotiatedCodec, streamSession) {
        runCatching { client.connectedHostPlatform() }.getOrDefault("") == "android"
    }
    val padSource = gamepadSource(
        controller = controlState?.isController == true && !hostPerms.viewOnly &&
            !userEnded && reconnectingAttempt == 0,
        allowed = hostPerms.allowGamepad,
        hardware = peripherals.hasHardwareGamepad,
        touch = effectiveShowGamepad && !editGamepadLayout && hasPadControls,
    )
    val padPaused = inputPaused
    val pointer = remember(streamSession, activeDisplayId) { StreamPointer() }
    DisposableEffect(input, streamSession, canPoint, activeDisplayId, activeLayoutId) {
        onModalOverlayChanged(!canPoint)
        onDispose { input.releaseAll() }
    }
    DisposableEffect(client, streamSession, padSource) {
        if (padSource != GamepadSource.NONE) client.attachGamepad(0u)
        onDispose {
            if (padSource != GamepadSource.NONE) {
                client.sendGamepadState(0u, 0u, 0, 0, 0, 0, 0u, 0u)
                client.detachGamepad(0u)
            }
        }
    }
    DisposableEffect(streamSession, padSource, padPaused) {
        onHardwarePadChanged(padSource == GamepadSource.HARDWARE && !padPaused)
        if (padSource != GamepadSource.NONE && padPaused) {
            client.sendGamepadState(0u, 0u, 0, 0, 0, 0, 0u, 0u)
        }
        onDispose { onHardwarePadChanged(false) }
    }
    val latestViewOnly by rememberUpdatedState(!canPoint)
    val latestPointer by rememberUpdatedState(pointer)
    var captureView by remember { mutableStateOf<SurfaceView?>(null) }
    DisposableEffect(captureView, canPoint, peripherals.hasExternalMouseOrKeyboard) {
        val targetView = captureView
        if (canPoint && peripherals.hasExternalMouseOrKeyboard) {
            targetView?.requestFocus()
            targetView?.requestPointerCapture()
        }
        onDispose { targetView?.releasePointerCapture() }
    }
    val latestNegotiatedCodec by rememberUpdatedState(negotiatedCodec)

    var decoder by remember { mutableStateOf<LowLatencyVideoDecoder?>(null) }

    fun micAllowed() = lifecycle?.currentState?.isAtLeast(Lifecycle.State.STARTED) == true &&
        !userEnded && reconnectingAttempt == 0 && !client.isDisconnected() &&
        !client.sessionPermissions().viewOnly && client.controlState().isController

    fun reportMic(result: MicResult) {
        streamToastBody = when (result) {
            MicResult.RESTRICTED -> if (zh) "取得主机控制权后才能开启麦克风。" else "Take control of the host to use the microphone."
            MicResult.DENIED -> if (zh) "请在系统设置中允许 PrismLink 使用麦克风。" else "Allow microphone access for PrismLink in Android settings."
            MicResult.UNAVAILABLE -> if (zh) "无法启动录音，请检查音频设备后重试。" else "Recording failed. Check your audio device and try again."
            else -> return
        }
        streamToastTitle = if (zh) "麦克风已关闭" else "Microphone off"
        streamToastOpenChat = false
        streamToastNonce += 1
    }

    val micPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        reportMic(mic.permissionResult(micAllowed(), granted))
    }

    DisposableEffect(lifecycle, mic) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE) {
                input.releaseAll()
                resumed = false
            } else if (event == Lifecycle.Event.ON_RESUME) {
                resumed = true
            }
            // Home can pause and resume without ever reaching STOP. The system
            // permission dialog also pauses us, so keep its pending request alive.
            if (event == Lifecycle.Event.ON_STOP || (event == Lifecycle.Event.ON_PAUSE && mic.enabled)) {
                mic.stop()
            }
        }
        lifecycle?.addObserver(observer)
        onDispose {
            lifecycle?.removeObserver(observer)
            mic.stop()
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
        audioBridge.start(outputChannels = 2)
        onDispose {
            mic.stop()
            releaseUploads()
            audioBridge.stop()
            decoder?.stop()
        }
    }

    val streaming = !userEnded && reconnectingAttempt == 0
    var firstFrameNotice by remember(decoder, streamSession, streaming) {
        mutableStateOf<LowLatencyVideoDecoder.Output?>(null)
    }
    LaunchedEffect(decoder, streamSession, streaming) {
        val activeDec = decoder ?: return@LaunchedEffect
        if (!streaming) return@LaunchedEffect
        monitorDecoderOutput(
            output = activeDec.output,
            connected = { !client.isDisconnected() },
            requestIdr = { client.requestIdr(it) },
            showNotice = { firstFrameNotice = it },
        )
    }

    LaunchedEffect(decoder, streamSession, streaming) {
        val activeDec = decoder ?: return@LaunchedEffect
        if (!streaming) return@LaunchedEffect
        launch(Dispatchers.IO) {
            while (isActive) {
                val frame = client.pollVideoFrame(16u)
                if (!isActive) break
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
                    activeDec.drainPendingOutput()
                    delay(8)
                }
            }
        }
    }

    LaunchedEffect(Unit) {
        launch(Dispatchers.IO) {
            val micBytesScratch = ByteArray(960 * 4)
            var configuredOutChannels = audioBridge.activeOutputChannels
            var lastAecDelayMsAt = 0L
            while (isActive) {
                val waitMs: UInt = if (mic.enabled) 8u else 16u
                var pcm = client.pollAudioPcmBlocking(waitMs)
                while (pcm != null) {
                    val srcChannels = pcm.channels.toInt().coerceIn(1, 8)
                    if (srcChannels != configuredOutChannels) {
                        val wasMicOn = mic.enabled
                        val actualOut = audioBridge.start(outputChannels = srcChannels)
                        if (wasMicOn) {
                            audioBridge.setMicEnabled(true)
                        }
                        configuredOutChannels = srcChannels
                        if (actualOut != srcChannels) {
                            // Hardware AAudio fell back (e.g. stereo speaker); downmix below.
                        }
                    }
                    val outBytes = if (srcChannels > 2 && audioBridge.activeOutputChannels == 2) {
                        LowLatencyAudioBridge.downmixInterleavedF32LeToStereo(pcm.pcmF32Le, srcChannels)
                    } else {
                        pcm.pcmF32Le
                    }
                    audioBridge.writePlaybackPcmBytes(outBytes, outBytes.size)
                    pcm = client.pollAudioPcm()
                }
                if (mic.enabled) {
                    val nowMs = SystemClock.uptimeMillis()
                    if (nowMs - lastAecDelayMsAt >= 80L) {
                        lastAecDelayMsAt = nowMs
                        client.setAecDelayMs(audioBridge.playbackBufferedMs().roundToInt())
                    }
                    val result = mic.pump(micBytesScratch, audioBridge::readMicPcmBytes, client::pushMicPcm)
                    if (result != MicResult.NONE) {
                        withContext(Dispatchers.Main) {
                            if (!mic.enabled) reportMic(result)
                        }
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
            }
        }

        // Batched Control / Collaboration / Reconnect / Permissions poll loop (1 FFI call / tick)
        launch(Dispatchers.IO) {
            var pollTick = 0
            while (isActive) {
                val wantTelemetry = reconnectingAttempt == 0 && (controlsExpanded || (pollTick % 5 == 0))
                pollTick++
                val snap = client.pollControlSnapshot(includeTelemetry = wantTelemetry)
                val nextTelemetry = snap.telemetry
                val nextPerms = snap.permissions
                val nextControlState = snap.controlState
                val nextPrivacy = snap.privacyBlackScreen
                val nextDisplays = snap.displays
                val nextVdId = snap.activeVirtualDisplayId
                val remoteText = snap.remoteClipboardText
                val newChats = snap.chats
                val newAnns = snap.annotations
                val fbResps = snap.fileBrowserResponses
                val ftEvents = snap.fileTransferEvents
                val handoffEvents = snap.handoffEvents
                val isDisc = snap.disconnected
                val discReason = snap.disconnectReason

                var refreshRemotePath: String? = null
                val endedByUser = withContext(Dispatchers.Main) {
                    if (wantTelemetry && telemetry != nextTelemetry) {
                        telemetry = nextTelemetry
                    }
                    if (isDisc || nextPerms.viewOnly || !nextControlState.isController) mic.stop()
                    if (hostPerms != nextPerms) hostPerms = nextPerms
                    if (controlState != nextControlState) controlState = nextControlState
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

                    if (!remoteText.isNullOrEmpty() && nextPerms.allowClipboard && !nextPerms.viewOnly) {
                        PrismLinkPeerService.suppressNextClipboardHash(remoteText)
                        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                        cm?.setPrimaryClip(ClipData.newPlainText("PrismLink", remoteText))
                    }

                    for (msg in newChats) {
                        if (msg.messageId in selfChatMessageIds || chatMessages.any { it.messageId == msg.messageId }) {
                            continue
                        }
                        chatMessages.add(msg)
                        if (chatMessages.size > 200) chatMessages.removeAt(0)
                        if (!showChatSheet) {
                            chatUnread++
                            if (settings.notificationsEnabled && settings.notifyOnChat) {
                                val sender = msg.senderName.ifBlank {
                                    if (msg.fromHost) (if (zh) "被控端" else "Host")
                                    else (if (zh) "其他设备" else "Peer")
                                }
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
                        if (uploadChecks.consume(fb)) continue
                        if (fb.ok) {
                            if (fb.op == "list") {
                                if (remotePath != fb.currentPath) fileStatusText = null
                                browserAvailable = true
                                remotePath = fb.currentPath
                                remoteEntries = fb.entries
                            } else if (fb.op == "mkdir" || fb.op == "delete") {
                                refreshRemotePath = remotePath
                            }
                        } else if (fb.error.isNotBlank()) {
                            if (fb.op == "list" && fb.error == "remote file browser disabled by host policy") {
                                browserAvailable = false
                                remoteEntries = emptyList()
                                remotePath = ""
                            }
                            fileStatusText = transferFailure(fb.error, zh)
                        }
                    }
                    for (ft in ftEvents) {
                        transfers.applyEvent(ft)
                        if (ft.direction == "upload" && (ft.status == "failed" || ft.status == "completed")) {
                            stagedUploads.remove(ft.transferId)?.let(::removeUpload)
                        }
                        when (ft.status) {
                            "pending" -> Unit
                            "completed" -> {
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
                            "failed" -> fileStatusText = null // Per-file details stay in Recent.
                        }
                    }
                    userEnded
                }

                refreshRemotePath?.let { path -> client.fileBrowserList(path) }

                if (!endedByUser && isDisc) {
                    withContext(Dispatchers.Main) { releaseUploads() }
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
                    // Leave a margin within the Host's 30s session resume window.
                    val waitUntil = SystemClock.elapsedRealtime() + 24_000L
                    for (attempt in 1..5) {
                        val abort = withContext(Dispatchers.Main) { userEnded }
                        if (abort || !isActive) break
                        val result = withContext(Dispatchers.Main) {
                            reconnectingAttempt = attempt
                            val remaining = waitUntil - SystemClock.elapsedRealtime()
                            val retry = streamNetwork.awaitRetry(attempt, remaining) { waitingForNetwork = it }
                            if (userEnded || !retry) null else onReconnect()
                        } ?: break
                        val failure = result.exceptionOrNull()
                        if (failure is PrismLinkFfiException.PinRequired ||
                            failure is PrismLinkFfiException.ApprovalDenied
                        ) {
                            withContext(Dispatchers.Main) {
                                if (!userEnded) {
                                    onReconnectFailed(failure)
                                    onDisconnect()
                                }
                            }
                            return@launch
                        }
                        val newCodec = result.getOrNull()
                        if (newCodec != null) {
                            recovered = true
                            withContext(Dispatchers.Main) {
                                reconnectingAttempt = 0
                                streamSession++
                                decoder?.reset(newCodec)
                                if (showFilesSheet) client.fileBrowserList(remotePath)
                            }
                            client.requestIdr("android-reconnected")
                            break
                        }
                    }
                    if (!recovered) {
                        withContext(Dispatchers.Main) {
                            if (!userEnded) {
                                onReconnectFailed(null)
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
                        }
                        break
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
                // Updating the viewport must not cancel the pointer coroutine mid-pinch.
                .remoteTouch(
                    client = client,
                    input = input,
                    pointer = pointer,
                    allowViewport = !inputPaused,
                    allowInput = canPoint,
                    mode = touchMode,
                    dragEnabled = sessionSettings.dragEnabled,
                    sensitivity = sessionSettings.trackpadSensitivity,
                    displayId = activeDisplayId,
                    viewport = videoBoxSize,
                    video = IntSize(videoWidth, videoHeight),
                    pan = { panOffset },
                    zoom = { zoomScale },
                    onHaptic = { code -> runCatching { view.performHapticFeedback(code) } },
                ) { pan, zoom ->
                    panOffset = pan
                    zoomScale = zoom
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
                                        latestPointer.move(Offset(dx.toFloat(), dy.toFloat()), videoWidth, videoHeight)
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
                                    input.button("physical-mouse-$btn", btn.toInt(), true)
                                    true
                                }
                                MotionEvent.ACTION_BUTTON_RELEASE -> {
                                    val btn: UByte = when (event.actionButton) {
                                        MotionEvent.BUTTON_SECONDARY -> 3u
                                        MotionEvent.BUTTON_TERTIARY -> 2u
                                        else -> 1u
                                    }
                                    input.button("physical-mouse-$btn", btn.toInt(), false)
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
                                captureView = this@apply
                            }

                            override fun surfaceChanged(h: SurfaceHolder, f: Int, w: Int, ht: Int) {}
                            override fun surfaceDestroyed(h: SurfaceHolder) {
                                input.releaseAll()
                                captureView = null
                                decoder?.stop()
                                decoder = null
                            }
                        })
                    }
                },
            )

            if (sessionSettings.showPointer && !effectiveViewOnly && !showWhiteboard) {
                LocalStreamPointer(pointer, zoomScale, panOffset)
            }

            // Transparent Whiteboard & Laser Pointer Canvas aligned to fitted + zoomed/panned video frame
            Canvas(
                modifier = Modifier
                    .fillMaxSize()
                    .graphicsLayer(
                        scaleX = zoomScale,
                        scaleY = zoomScale,
                        translationX = panOffset.x,
                        translationY = panOffset.y,
                    )
                    .then(
                        if (showWhiteboard && !effectiveViewOnly) {
                            Modifier.pointerInput(wbLaserMode, wbColorIdx, activeDisplayId, videoBoxSize, zoomScale, panOffset) {
                                fun toVideoNorm(offset: Offset): Pair<Float, Float> {
                                    val w = videoBoxSize.width.coerceAtLeast(1).toFloat()
                                    val h = videoBoxSize.height.coerceAtLeast(1).toFloat()
                                    val nx = (offset.x / w).coerceIn(0f, 1f)
                                    val ny = (offset.y / h).coerceIn(0f, 1f)
                                    return nx to ny
                                }
                                detectDragGestures(
                                    onDragStart = { offset ->
                                        wbActivePts = listOf(toVideoNorm(offset))
                                    },
                                    onDrag = { change, _ ->
                                        change.consume()
                                        val pt = toVideoNorm(change.position)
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
                        drawCircle(
                            color,
                            radius = widthPx * 1.6f,
                            center = Offset(pts[0].first * size.width, pts[0].second * size.height),
                        )
                    } else {
                        val path = Path().apply {
                            moveTo(pts[0].first * size.width, pts[0].second * size.height)
                            for (i in 1 until pts.size) {
                                lineTo(pts[i].first * size.width, pts[i].second * size.height)
                            }
                        }
                        drawPath(
                            path,
                            color = color,
                            style = Stroke(width = widthPx, cap = StrokeCap.Round, join = StrokeJoin.Round),
                        )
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

        if (effectiveShowGamepad && (editGamepadLayout || !inputPaused)) {
            val padEnabled = padSource == GamepadSource.TOUCH && !padPaused
            VirtualGamepadOverlay(
                allowKeys = canPoint,
                allowPad = padEnabled,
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
                    if (padSource == GamepadSource.TOUCH && !padPaused) {
                        client.sendGamepadState(0u, btns, lx, ly, rx, ry, lt, rt)
                    }
                },
                onKey = { control, pressed ->
                    val owner = "overlay-${control.id}"
                    if (!pressed) input.release(owner)
                    else if (canPoint) {
                        if (control.kind == VirtualControlKind.MOUSE_BUTTON) input.button(owner, control.code, true)
                        else input.key(owner, control.code.toUShort(), true)
                    }
                },
            )
        }

        // Top Telemetry Pill & Observer / Controller Control Bar
        StreamStatusControlBar(
            zh = zh,
            reconnectingAttempt = reconnectingAttempt,
            awaitingApproval = awaitingApproval,
            waitingForNetwork = waitingForNetwork,
            telemetry = telemetry,
            videoWidth = videoWidth,
            videoHeight = videoHeight,
            controlState = controlState,
            hostPerms = hostPerms,
            zoomScale = zoomScale,
            onCancelReconnect = ::cancelReconnect,
            onRequestControl = {
                scope.launch(Dispatchers.IO) { client.requestControlHandoff("") }
                handoffBannerMsg = if (zh) "已发送控制权请求…" else "Control request sent…"
            },
            onResetZoom = {
                zoomScale = 1f
                panOffset = Offset.Zero
            },
            modifier = Modifier
                .align(Alignment.TopCenter)
                .displayCutoutPadding()
                .padding(top = 8.dp),
        )

        // Control Handoff Approval Dialog for active Android controller
        pendingHandoff?.let { req ->
            ControlHandoffApprovalDialog(
                zh = zh,
                request = req,
                onApprove = {
                    val rid = req.requestId
                    pendingHandoff = null
                    scope.launch(Dispatchers.IO) {
                        client.respondControlHandoff(rid, true, "approved")
                    }
                },
                onDeny = {
                    val rid = req.requestId
                    pendingHandoff = null
                    scope.launch(Dispatchers.IO) {
                        client.respondControlHandoff(rid, false, "denied")
                    }
                },
            )
        }

        handoffBannerMsg?.let { msg ->
            ControlHandoffBanner(
                message = msg,
                onDismiss = { if (handoffBannerMsg == msg) handoffBannerMsg = null },
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .displayCutoutPadding()
                    .padding(top = 44.dp),
            )
        }

        // Whiteboard Mini Toolstrip
        if (showWhiteboard) {
            WhiteboardToolstrip(
                zh = zh,
                laserMode = wbLaserMode,
                onToggleLaserMode = { wbLaserMode = !wbLaserMode },
                colorsList = wbColors,
                selectedColorIdx = wbColorIdx,
                onSelectColor = { wbColorIdx = it },
                onUndo = {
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
                onClear = {
                    wbStrokes.clear()
                    client.sendAnnotation(
                        AndroidAnnotationEvent(0uL, "clear", activeDisplayId.toUInt(), 0u, 0f, emptyList(), false),
                    )
                },
                onClose = { showWhiteboard = false },
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .displayCutoutPadding()
                    .padding(top = 46.dp),
            )
        }

        if (showOptions) {
            StreamOptionsDialog(
                zh,
                sessionSettings,
                "${videoWidth}×${videoHeight} · ${negotiatedCodec.uppercase()}",
                !effectiveViewOnly,
                apply = { next ->
                    val previous = sessionSettings
                    if (!effectiveViewOnly && (
                            previous.width != next.width || previous.height != next.height ||
                                previous.fps != next.fps || previous.bitrateMbps != next.bitrateMbps
                            )
                    ) {
                        client.reconfigureStream(
                            next.width.toUInt(),
                            next.height.toUInt(),
                            next.fps.toUInt(),
                            next.bitrateMbps.toUInt() * 1000u,
                        )
                    }
                    sessionSettings = next
                    showOptions = false
                },
                dismiss = { showOptions = false },
                onSaveAsGlobalDefault = { next ->
                    onSaveGlobalSettings(next)
                    streamToastTitle = if (zh) "已更新全局默认画质与操控设置" else "Saved as global default"
                    streamToastBody = next.shortSpecBadge()
                    streamToastOpenChat = false
                    streamToastNonce++
                },
            )
        }

        FloatingControlOrb(
            zh = zh,
            onExpanded = { controlsExpanded = it },
            showPointer = sessionSettings.showPointer,
            onTogglePointer = { sessionSettings = sessionSettings.copy(showPointer = !sessionSettings.showPointer) },
            onOptions = { showOptions = true },
            touchMode = touchMode,
            onToggleTouchMode = {
                val modes = TouchControlMode.entries
                val nextMode = modes[(touchMode.ordinal + 1) % modes.size]
                sessionSettings = sessionSettings.copy(defaultTouchMode = nextMode)
                streamToastTitle = if (zh) "已切换触控模式" else "Touch mode"
                streamToastBody = nextMode.label(zh)
                streamToastOpenChat = false
                streamToastNonce++
            },
            showGamepad = effectiveShowGamepad,
            onToggleGamepad = {
                showGamepadManual = !showGamepadManual
                if (!showGamepadManual) editGamepadLayout = false
                if (showGamepadManual && effectiveViewOnly && !hostPerms.allowGamepad) {
                    showGamepadManual = false
                    streamToastTitle = if (zh) "游戏输入不可用" else "Game controls unavailable"
                    streamToastBody = if (zh) "请先取得控制权与主机输入授权。" else "Request control and input access from the host."
                    streamToastOpenChat = false
                    streamToastNonce++
                } else if (showGamepadManual && !effectiveViewOnly && hasPadControls &&
                    (peripherals.hasHardwareGamepad || !hostPerms.allowGamepad)
                ) {
                    if (activeLayout.id == "standard") {
                        activeLayoutId = layoutProfiles.firstOrNull { it.id == "pc_shooter" }?.id ?: activeLayoutId
                    }
                    streamToastTitle = if (zh) "仅显示键鼠映射" else "Keyboard and mouse bindings only"
                    streamToastBody = if (peripherals.hasHardwareGamepad) {
                        if (zh) "已连接实体手柄，优先使用实体输入。" else "The physical gamepad is active."
                    } else {
                        if (zh) "虚拟手柄需要主机单独授权。" else "The host must grant gamepad access separately."
                    }
                    streamToastOpenChat = false
                    streamToastNonce++
                }
            },
            editGamepadLayout = editGamepadLayout,
            onToggleEditGamepadLayout = {
                if (!editGamepadLayout) showGamepadManual = true
                editGamepadLayout = !editGamepadLayout
            },
            micEnabled = mic.enabled,
            onToggleMic = {
                val granted = ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) ==
                    PackageManager.PERMISSION_GRANTED
                val result = mic.toggle(micAllowed(), granted)
                if (result == MicResult.REQUEST_PERMISSION) {
                    micPermLauncher.launch(Manifest.permission.RECORD_AUDIO)
                } else {
                    reportMic(result)
                }
            },
            showPcKeyboard = showPcKeyboard,
            onTogglePcKeyboard = { showPcKeyboard = !showPcKeyboard },
            onPushClipboard = {
                if (!hostPerms.allowClipboard || hostPerms.viewOnly) {
                    streamToastTitle = if (zh) "剪贴板同步不可用" else "Clipboard unavailable"
                    streamToastBody = if (zh) "当前会话未授予剪贴板权限或处于仅观看模式" else "Clipboard is disabled or view-only"
                    streamToastOpenChat = false
                    streamToastNonce++
                    return@FloatingControlOrb
                }
                val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                val clip = cm?.primaryClip
                if (clip == null || clip.itemCount == 0 || PrismLinkPeerService.isSensitiveClipDescription(clip.description)) {
                    streamToastTitle = if (zh) "未推送剪贴板" else "Clipboard skipped"
                    streamToastBody = if (zh) "剪贴板为空或已被标记为敏感内容" else "Clipboard is empty or marked sensitive"
                    streamToastOpenChat = false
                    streamToastNonce++
                    return@FloatingControlOrb
                }
                val txt = clip.getItemAt(0).text?.toString()
                if (!txt.isNullOrEmpty()) {
                    client.sendClipboardText(txt)
                    streamToastTitle = if (zh) "已推送剪贴板" else "Clipboard pushed"
                    streamToastBody = txt.take(60)
                    streamToastOpenChat = false
                    streamToastNonce++
                }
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
                mic.stop()
                userEnded = true
                onDisconnect()
            },
            isAndroidHost = isAndroidHost,
            onAndroidNavAction = { action ->
                if (!effectiveViewOnly) client.sendSpecialKey(action)
            },
        )

        // Chat and host events keep priority. Local decoder notices never post to Android.
        val showVideoNotice = streamToastTitle == null && firstFrameNotice != null
        val unavailable = firstFrameNotice == LowLatencyVideoDecoder.Output.UNAVAILABLE
        fun dismissStreamToast() {
            if (showVideoNotice) firstFrameNotice = null else streamToastTitle = null
        }
        if (streamToastTitle != null || showVideoNotice) {
            Row(
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .statusBarsPadding()
                    .displayCutoutPadding()
                    .padding(top = if (reconnectingAttempt > 0) 76.dp else 48.dp, start = 16.dp, end = 16.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(colors.hudGlass)
                    .border(1.dp, colors.accentPrimary.copy(alpha = 0.7f), RoundedCornerShape(14.dp))
                    .clickable {
                        if (!showVideoNotice && streamToastOpenChat) {
                            chatUnread = 0
                            showChatSheet = true
                        }
                        dismissStreamToast()
                    }
                    .padding(horizontal = 14.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Column(modifier = Modifier.widthIn(max = 260.dp)) {
                    Text(
                        text = streamToastTitle ?: when {
                            unavailable -> if (zh) "无法启动视频解码器" else "Video decoder unavailable"
                            else -> if (zh) "正在等待主机画面" else "Waiting for video"
                        },
                        color = colors.textPrimary,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                    )
                    val body = when {
                        !showVideoNotice -> streamToastBody
                        unavailable -> if (zh) "请返回设备列表，更换视频编码后重连。" else "Go back, change the video codec and reconnect."
                        zh -> "已请求新画面。若仍无画面，请检查主机的屏幕共享权限。"
                        else -> "Requested a fresh frame. If the screen stays blank, check screen capture access on the host."
                    }
                    if (body.isNotBlank()) {
                        Text(
                            text = body,
                            color = colors.textSecondary,
                            fontSize = 11.5.sp,
                            maxLines = if (showVideoNotice) 4 else 2,
                        )
                    }
                }
                IconButton(
                    onClick = { dismissStreamToast() },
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

        if (showPcKeyboard && canPoint) {
            PcVirtualKeyboardBar(
                onSendKey = { usage, pressed ->
                    if (!pressed || canPoint) input.key("keyboard-$usage", usage, pressed)
                },
                onSendText = { text -> if (!effectiveViewOnly) client.sendAsrText(text) },
                onClose = { showPcKeyboard = false },
                zh = zh,
                isAndroidHost = isAndroidHost,
                onAndroidNavAction = { action ->
                    if (!effectiveViewOnly) client.sendSpecialKey(action)
                },
                modifier = Modifier.align(Alignment.BottomCenter),
            )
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
                            mic.stop()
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

        // Confirm each offer independently, including browser downloads.
        pendingFileOffer?.let { offer ->
            IncomingFileOfferDialog(
                zh = zh,
                offer = offer,
                canTransferFiles = canTransferFiles,
                onAccept = {
                    client.respondIncomingFileOffer(offer.transferId, true)
                    transfers.dismiss(offer.transferId)
                },
                onDecline = {
                    client.respondIncomingFileOffer(offer.transferId, false)
                    transfers.dismiss(offer.transferId)
                },
            )
        }

        // Frosted ModalBottomSheet 1: Session Chat
        if (showChatSheet) {
            StreamChatSheet(
                zh = zh,
                client = client,
                sendScope = scope,
                messages = chatMessages,
                selfMessageIds = selfChatMessageIds,
                draft = chatDraft,
                onDraftChange = { chatDraft = it },
                onMessageSent = { sent ->
                    selfChatMessageIds.add(sent.messageId)
                    chatMessages.add(sent)
                },
                onDismiss = { showChatSheet = false },
            )
        }

        // Frosted ModalBottomSheet 2: Remote File Browser + Upload + Download Export
        if (showFilesSheet) {
            StreamFilesSheet(
                zh = zh,
                client = client,
                remotePath = remotePath,
                remoteEntries = remoteEntries,
                browserAvailable = browserAvailable,
                canTransferFiles = canTransferFiles,
                transfers = transfers,
                fileStatusText = fileStatusText,
                newFolderName = newFolderName,
                onNewFolderNameChange = { newFolderName = it },
                exportingPath = exportingPath,
                onRequestUpload = { target ->
                    uploadTarget = target
                    try {
                        uploadPicker.launch(arrayOf("*/*"))
                    } catch (_: ActivityNotFoundException) {
                        fileStatusText = if (zh) "无法打开文件选择器" else "File picker unavailable"
                    }
                },
                onRequestExport = { dl ->
                    exportingPath = dl.absolutePath
                    try {
                        exportPicker.launch(dl.name)
                    } catch (_: ActivityNotFoundException) {
                        exportingPath = null
                        fileStatusText = if (zh) "无法打开文件选择器" else "File picker unavailable"
                    }
                },
                onRefresh = {
                    fileStatusText = null
                    client.fileBrowserList(remotePath)
                },
                onDismiss = { showFilesSheet = false },
            )
        }

        // Frosted ModalBottomSheet 3: Displays, Virtual Display, Host Mute, Privacy, Special Keys & Power
        if (showControlsSheet) {
            StreamControlsSheet(
                zh = zh,
                client = client,
                sessionSettings = sessionSettings,
                displays = displays,
                activeDisplayId = activeDisplayId,
                onSelectDisplay = { activeDisplayId = it },
                activeVirtualDisplayId = activeVirtualDisplayId,
                hostAudioMuted = hostAudioMuted,
                onToggleHostAudioMute = {
                    hostAudioMuted = !hostAudioMuted
                    client.setHostAudioMute(hostAudioMuted)
                },
                privacyOn = privacyOn,
                isAndroidHost = isAndroidHost,
                effectiveViewOnly = effectiveViewOnly,
                allowRemotePower = hostPerms.allowRemotePower,
                onDismiss = { showControlsSheet = false },
            )
        }
    }
}
