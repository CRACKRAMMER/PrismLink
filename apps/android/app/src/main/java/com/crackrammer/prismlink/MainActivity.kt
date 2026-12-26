package com.crackrammer.prismlink

import android.Manifest
import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.crackrammer.prismlink.host.OPEN_HOST_REQUESTS
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.ui.AndroidLang
import com.crackrammer.prismlink.ui.AndroidThemeMode
import com.crackrammer.prismlink.ui.PrismLinkTheme
import com.crackrammer.prismlink.ui.home.PrismLinkApp
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.prismlink_client_ffi.PrismLinkAndroidClient
import java.util.Locale

enum class TouchControlMode { Trackpad, DirectTouch, Relative }

// Android can filter mDNS on Wi-Fi. Release the lock even if a connection
// is still waiting for the host operator after the discovery phase.
internal suspend fun <T> withLanMulticast(context: Context, block: () -> T): T = coroutineScope {
    val lock = runCatching {
        context.applicationContext.getSystemService(WifiManager::class.java)
            ?.createMulticastLock("prismlink-mdns")?.apply {
                setReferenceCounted(false)
                acquire()
            }
    }.getOrNull() ?: return@coroutineScope block()
    val expiry = launch(start = CoroutineStart.UNDISPATCHED) {
        try {
            delay(4000)
        } finally {
            runCatching { lock.release() }
        }
    }
    try {
        block()
    } finally {
        expiry.cancel()
    }
}

internal fun postPrismLinkNotification(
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
        .setSmallIcon(R.drawable.ic_stat_prismlink)
        .setContentTitle(title)
        .setContentText(body)
        .setAutoCancel(true)
        .setContentIntent(pending)
        .build()
    runCatching { nm.notify(notifId, notif) }
}

class MainActivity : ComponentActivity() {
    // Persistent 0600 Ed25519 identity inside app-private filesDir
    private val client by lazy {
        PrismLinkAndroidClient.newWithStorageDir(filesDir.absolutePath)
    }
    internal val heldInput by lazy { HeldStreamInput(client::sendKey, client::sendMouseButton) }
    private val openHost = mutableStateOf(false)
    private val openCollab = mutableStateOf(false)
    private val pendingDeepLink = mutableStateOf<String?>(null)
    @Volatile
    private var streamingActive: Boolean = false
    @Volatile
    private var modalOverlayOpen: Boolean = false
    private var hardwarePadActive = false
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
        openHost.value = intent?.action == OPEN_HOST_REQUESTS
        openCollab.value = intent?.action == PrismLinkPeerService.OPEN_COLLABORATION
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
                    openHostRequests = openHost.value,
                    onHostOpened = { openHost.value = false },
                    openCollaboration = openCollab.value,
                    onCollaborationOpened = { openCollab.value = false },
                    incomingDeepLink = pendingDeepLink.value,
                    onDeepLinkConsumed = { pendingDeepLink.value = null },
                    onStreamingChanged = { active ->
                        streamingActive = active
                        isStreaming = active
                        if (!active) modalOverlayOpen = false
                    },
                    onModalOverlayChanged = { open -> modalOverlayOpen = open },
                    onHardwarePadChanged = { active ->
                        hardwarePadActive = active
                        if (!active) {
                            hwGamepadButtons = 0
                            hwLx = 0
                            hwLy = 0
                            hwRx = 0
                            hwRy = 0
                            hwLt = 0u
                            hwRt = 0u
                        }
                    },
                    onKeepScreenOnChanged = { enabled -> keepScreenOn = enabled },
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        openHost.value = intent.action == OPEN_HOST_REQUESTS
        openCollab.value = intent.action == PrismLinkPeerService.OPEN_COLLABORATION
        pendingDeepLink.value = intent.dataString
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            // Android 10+ restricts ClipboardManager.getPrimaryClip() to the focused window:
            // re-read clipboard on focus gain so text copied in other apps syncs automatically.
            PrismLinkPeerService.syncClipboardFromForeground(this)
        } else if (streamingActive) {
            heldInput.releaseAll()
            if (hardwarePadActive) client.sendGamepadState(0u, 0u, 0, 0, 0, 0, 0u, 0u)
        }
    }

    @SuppressLint("RestrictedApi")
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        // Guard against hijacking keyboard input when chat/files/dictation/disconnect dialogs are open!
        if (streamingActive && !modalOverlayOpen) {
            val src = event.source
            val isGamepad = (src and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD ||
                (src and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK
            if (isGamepad) {
                if (!hardwarePadActive) return super.dispatchKeyEvent(event)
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
                        if (event.repeatCount == 0) heldInput.key("physical-${event.deviceId}-$hid", hid, true)
                        return true
                    } else if (event.action == KeyEvent.ACTION_UP) {
                        heldInput.key("physical-${event.deviceId}-$hid", hid, false)
                        return true
                    }
                }
            }
        }
        return super.dispatchKeyEvent(event)
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
        if (streamingActive && hardwarePadActive && !modalOverlayOpen &&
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
        if (streamingActive) heldInput.releaseAll()
        super.onDestroy()
        streamingActive = false
        modalOverlayOpen = false
        client.disconnect()
    }
}
