package com.crackrammer.prismlink.host

import android.app.ActivityOptions
import android.app.KeyguardManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import com.crackrammer.prismlink.R
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.media.MediaFormat
import android.media.Ringtone
import android.media.RingtoneManager
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PersistableBundle
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.util.DisplayMetrics
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.WindowManager
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import com.crackrammer.prismlink.MainActivity
import org.json.JSONObject
import uniffi.prismlink_client_ffi.AndroidFileOffer
import uniffi.prismlink_client_ffi.AndroidSyncedNotification
import uniffi.prismlink_client_ffi.AndroidPlayer
import uniffi.prismlink_client_ffi.AndroidClipboardHistoryItem
import uniffi.prismlink_client_ffi.AndroidHostAuthorizedClient
import uniffi.prismlink_client_ffi.AndroidHostControlCallback
import uniffi.prismlink_client_ffi.AndroidHostInputCallback
import uniffi.prismlink_client_ffi.AndroidHostPendingApproval
import uniffi.prismlink_client_ffi.AndroidPairedPeer
import uniffi.prismlink_client_ffi.PrismLinkAndroidHostServer
import uniffi.prismlink_client_ffi.PrismLinkPeerDaemon
import java.net.Inet4Address
import java.net.NetworkInterface
import java.security.MessageDigest
import java.io.File
import java.util.UUID
import androidx.core.content.FileProvider
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

data class AndroidHostRuntimePrefs(
    val hostEnabled: Boolean = false,
    val independentVirtualDisplay: Boolean = false,
    val turnOffPhysicalScreen: Boolean = false,
    val enableAudioCapture: Boolean = true,
    val collaborationEnabled: Boolean = true,
    val localDeviceName: String = "",
    val maxResolutionEdge: Int = 1920,
    val maxFps: Int = 60,
    val preferredCodec: String = "auto",
)

data class PeerShare(val deviceId: String, val isUrl: Boolean, val text: String)

data class AndroidHostServiceSnapshot(
    val serviceRunning: Boolean = false,
    val collaborationRunning: Boolean = false,
    val collaborationError: String? = null,
    val players: List<AndroidPlayer> = emptyList(),
    val pendingFiles: List<AndroidFileOffer> = emptyList(),
    val notifications: List<AndroidSyncedNotification> = emptyList(),
    val sharedItems: List<PeerShare> = emptyList(),
    val lockscreenTarget: Pair<String, String>? = null,
    val hostDesiredEnabled: Boolean = false,
    val hostServerRunning: Boolean = false,
    val capturing: Boolean = false,
    val hostId: String = "",
    val shortFingerprint: String = "",
    val peerDeviceId: String = "",
    val peerDeviceName: String = "",
    val hostTcpPort: Int = 48989,
    val hostUdpPort: Int = 48989,
    val peerTcpPort: Int = 48990,
    val lanIp: String = "",
    val pin: String = "",
    val pinExpiresUnixSecs: Long = 0L,
    val pairingUri: String = "",
    val activeSessionCount: Int = 0,
    val activeDisplayId: Int = 0,
    val audioDegraded: Boolean = false,
    val audioDegradedReason: String? = null,
    val lastError: String? = null,
    val privilegeStatus: PrivilegeStatus = PrivilegeManager.status(),
    val accessAlert: AccessAlert? = null,
    val pendingApprovals: List<AndroidHostPendingApproval> = emptyList(),
    val authorizedClients: List<AndroidHostAuthorizedClient> = emptyList(),
    val pairedPeers: List<AndroidPairedPeer> = emptyList(),
    val clipboardHistory: List<AndroidClipboardHistoryItem> = emptyList(),
)

/**
 * Always-on low-power Android ForegroundService hosting:
 * 1. Rust `PrismLinkPeerDaemon` (TCP 48990): persistent TLS 1.3 Control Plane & P0 collaboration
 *    plugins (clipboard with `EXTRA_IS_SENSITIVE` filter, file/URL share, notification sync, media).
 * 2. On-demand Rust `PrismLinkAndroidHostServer` (TCP/UDP 48989, mDNS `_prismlink._tcp`):
 *    starts automatically when Host mode is enabled & Tier 1/Tier 2 privilege is active; allocates
 *    hardware `MediaCodec` + Binder `VirtualDisplay` + `socketpair` audio strictly on demand when
 *    a desktop/mobile client connects, releasing everything immediately on disconnect.
 *
 * Security invariants:
 * - Never auto-issues or auto-rotates 6-digit PINs in the background; operator-initiated only.
 * - `require_session_approval = true` (`Ask`-by-default) unless paired unattended is opted in.
 * - `EXTRA_IS_SENSITIVE` + SHA-256 content-hash anti-loop protects passwords, PINs, and paste ops.
 * - Unified revocation removes trust across BOTH `HostServer` and `PeerDaemon`.
 */
class PrismLinkPeerService : Service() {
    private val lifecycleLock = Any()
    private val destroyed = AtomicBoolean(false)

    private val accessAlerts = HostAccessAlerts()
    private val sharedItems = ArrayDeque<PeerShare>()
    private var lastNotifiedFileOfferKey: String? = null
    @Volatile
    private var lockscreenInitialized = false
    private val lockscreen by lazy {
        lockscreenInitialized = true
        RemotePlayerSession(this)
    }
    private var collaborationError: String? = null
    private var clipboardManager: ClipboardManager? = null
    private var scheduler: ScheduledExecutorService? = null
    private var captureExecutor: ExecutorService? = null
    private var inputExecutor: ExecutorService? = null
    private val mainHandler = Handler(Looper.getMainLooper())

    private fun postToScheduler(block: () -> Unit): Boolean {
        if (destroyed.get()) return false
        val exec = scheduler ?: return false
        return try {
            exec.execute {
                if (!destroyed.get()) block()
            }
            true
        } catch (_: RejectedExecutionException) {
            false
        }
    }

    @Volatile
    private var nsdManager: NsdManager? = null

    @Volatile
    private var nsdRegistrationListener: NsdManager.RegistrationListener? = null

    @Volatile
    private var cachedBatteryPct: Int = -1

    @Volatile
    private var cachedCharging: Boolean = false

    @Volatile
    private var cachedScreenLocked: Boolean = false

    @Volatile
    private var cachedNetworkType: String = "unknown"

    @Volatile
    private var cachedLanIpv4: String = ""

    private var systemStateReceiverRegistered = false
    private var networkCallbackRegistered = false

    private val systemStateReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (destroyed.get() || intent == null) return
            when (intent.action) {
                Intent.ACTION_BATTERY_CHANGED -> {
                    val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
                    val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100)
                    val pct = if (level >= 0 && scale > 0) (level * 100) / scale else -1
                    val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
                    val charging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
                        status == BatteryManager.BATTERY_STATUS_FULL
                    if (pct != cachedBatteryPct || charging != cachedCharging) {
                        cachedBatteryPct = pct
                        cachedCharging = charging
                        postToScheduler { publishTelemetrySnapshot() }
                    }
                }
                Intent.ACTION_SCREEN_ON, Intent.ACTION_SCREEN_OFF, Intent.ACTION_USER_PRESENT -> {
                    val km = getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager
                    val locked = km?.isDeviceLocked == true
                    if (locked != cachedScreenLocked) {
                        cachedScreenLocked = locked
                        postToScheduler { publishTelemetrySnapshot() }
                    }
                }
            }
        }
    }

    private val networkCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            refreshCachedNetworkState(network)
        }

        override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
            val nextType = networkTypeFromCaps(caps)
            if (nextType != cachedNetworkType) {
                cachedNetworkType = nextType
                postToScheduler { publishTelemetrySnapshot() }
            }
        }

        override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
            refreshCachedNetworkState(network)
        }

        override fun onLost(network: Network) {
            cachedLanIpv4 = ""
            cachedNetworkType = "unknown"
            postToScheduler {
                cachedLanIpv4 = resolveLanIpv4()
                publishTelemetrySnapshot()
                if (snapshotListeners.isNotEmpty()) publishServiceSnapshot()
            }
        }
    }

    private fun networkTypeFromCaps(caps: NetworkCapabilities?): String = when {
        caps?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true -> "wifi"
        caps?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true -> "cellular"
        caps?.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) == true -> "ethernet"
        else -> "unknown"
    }

    private fun refreshCachedNetworkState(network: Network? = null) {
        val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        val target = network ?: cm?.activeNetwork
        val nextType = networkTypeFromCaps(cm?.getNetworkCapabilities(target))
        postToScheduler {
            val nextIp = resolveLanIpv4()
            val changed = nextType != cachedNetworkType || nextIp != cachedLanIpv4
            cachedNetworkType = nextType
            cachedLanIpv4 = nextIp
            if (changed) {
                publishTelemetrySnapshot()
                if (snapshotListeners.isNotEmpty()) publishServiceSnapshot()
            }
        }
    }

    @Volatile
    private var activeRingtone: Ringtone? = null

    @Volatile
    private var ringStopFuture: ScheduledFuture<*>? = null

    @Volatile
    private var activeHostServer: PrismLinkAndroidHostServer? = null

    @Volatile
    private var activeHostPipeline: AndroidHostPipeline? = null

    @Volatile
    private var currentPin: String = ""

    @Volatile
    private var currentPinExpiresUnixSecs: Long = 0L

    @Volatile
    private var currentPairingUri: String = ""

    @Volatile
    private var lastHostError: String? = null

    // Strictly separate physical screen metrics from active encoded stream dimensions (Conc P0-1)
    @Volatile
    private var physicalWidth: Int = 1080

    @Volatile
    private var physicalHeight: Int = 2400

    @Volatile
    private var physicalDpi: Int = 420

    @Volatile
    private var activeStreamWidth: Int = 1080

    @Volatile
    private var activeStreamHeight: Int = 2400

    @Volatile
    private var lastCaptureReqW: Int = 1080

    @Volatile
    private var lastCaptureReqH: Int = 2400

    @Volatile
    private var lastCaptureReqFps: Int = 60

    @Volatile
    private var lastCaptureReqBitrateKbps: Int = 16_000

    @Volatile
    private var lastCaptureReqCodec: String = "h264"

    // Input state strictly accessed on single-thread `inputExecutor`
    private var cursorPxX: Float = 540f
    private var cursorPxY: Float = 1200f
    private var leftButtonHeld: Boolean = false
    private val heldModifierHids = LinkedHashSet<Int>()
    private val heldKeyCodes = LinkedHashSet<Int>()
    private var modifierMetaState: Int = 0

    private val privListener: (PrivilegeStatus) -> Unit = { st ->
        postToScheduler {
            if (st.active && loadPrefs(applicationContext).hostEnabled) {
                ensureHostServerStarted()
            } else if (!st.active) {
                stopHostServerInternal()
            }
            publishTelemetrySnapshot()
            publishServiceSnapshot()
        }
    }

    private val clipboardListener = ClipboardManager.OnPrimaryClipChangedListener {
        pushPrimaryClipIfAllowed(clipboardManager)
    }

    private fun pushPrimaryClipIfAllowed(cm: ClipboardManager?) {
        if (destroyed.get()) return
        if (!latestSnapshot.canSend("clipboard.send.text")) return
        val clip = runCatching { cm?.primaryClip }.getOrNull() ?: return
        if (clip.itemCount <= 0) return
        // Check sensitivity BEFORE reading text so password managers / PINs never enter JVM heap
        val desc = clip.description ?: return
        if (isSensitiveClipDescription(desc)) return
        // Use direct `.text` instead of `coerceToText()` to avoid dereferencing `content://` URIs
        val text = clip.getItemAt(0)?.text?.toString().orEmpty()
        if (text.isEmpty()) return
        if (isSuppressedClipboardText(text)) return
        if (runCatching { activeDaemon?.isPairingCodeActive(text) == true }.getOrDefault(false)) return
        postToScheduler {
            if (latestSnapshot.canSend("clipboard.send.text")) {
                runCatching { activeDaemon?.pushLocalClipboardText(text, false) }
            }
            publishServiceSnapshot()
        }
    }

    override fun onCreate() {
        super.onCreate()
        val fgsStarted = runCatching {
            val fgsType = ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
            ServiceCompat.startForeground(
                this,
                SERVICE_NOTIFICATION_ID,
                buildForegroundNotification(localized("后台服务运行中", "Background service active")),
                fgsType,
            )
            true
        }.getOrDefault(false)
        if (!fgsStarted) {
            stopSelf()
            return
        }

        destroyed.set(false)
        instance = this
        serviceRunningFlag.set(true)
        detectPhysicalDisplayMetrics()

        val exec = Executors.newSingleThreadScheduledExecutor { r ->
            Thread(r, "prismlink-peer-svc").apply { isDaemon = true }
        }
        scheduler = exec
        captureExecutor = Executors.newSingleThreadExecutor { r ->
            Thread(r, "prismlink-host-cap").apply { isDaemon = true }
        }
        inputExecutor = Executors.newSingleThreadExecutor { r ->
            Thread(r, "prismlink-host-input").apply { isDaemon = true }
        }

        // Seed initial battery / lock / network state and register event-driven OS receivers
        // instead of polling sticky broadcasts and enumerating NetworkInterfaces every 2s.
        runCatching {
            val filter = IntentFilter().apply {
                addAction(Intent.ACTION_BATTERY_CHANGED)
                addAction(Intent.ACTION_SCREEN_ON)
                addAction(Intent.ACTION_SCREEN_OFF)
                addAction(Intent.ACTION_USER_PRESENT)
            }
            val sticky = ContextCompat.registerReceiver(
                this,
                systemStateReceiver,
                filter,
                ContextCompat.RECEIVER_NOT_EXPORTED,
            )
            systemStateReceiverRegistered = true
            if (sticky != null) {
                val level = sticky.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
                val scale = sticky.getIntExtra(BatteryManager.EXTRA_SCALE, 100)
                cachedBatteryPct = if (level >= 0 && scale > 0) (level * 100) / scale else -1
                val st = sticky.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
                cachedCharging = st == BatteryManager.BATTERY_STATUS_CHARGING ||
                    st == BatteryManager.BATTERY_STATUS_FULL
            }
            val km = getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager
            cachedScreenLocked = km?.isDeviceLocked == true
        }
        runCatching {
            val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            if (cm != null) {
                cachedNetworkType = networkTypeFromCaps(cm.getNetworkCapabilities(cm.activeNetwork))
                cm.registerDefaultNetworkCallback(networkCallback)
                networkCallbackRegistered = true
            }
        }

        postToScheduler {
            cachedLanIpv4 = resolveLanIpv4()
            ensurePeerDaemonStarted()
            if (loadPrefs(applicationContext).hostEnabled && PrivilegeManager.status().active) {
                ensureHostServerStarted()
            }
            publishTelemetrySnapshot()
            publishServiceSnapshot()
        }
        exec.scheduleWithFixedDelay({
            if (destroyed.get()) return@scheduleWithFixedDelay
            val hadEvents = drainDaemonUiEvents()
            if (snapshotListeners.isNotEmpty() || (lockscreenInitialized && lockscreen.target != null)) {
                publishServiceSnapshot()
            } else {
                // Lightweight background maintenance when UI is not attached: keep approval alerts,
                // incoming file offer notifications, and PIN expiry clean without copying 50
                // clipboard thumbnails across UniFFI.
                publishBackgroundAlertsOnly(hadEvents)
            }
        }, 1, 2, TimeUnit.SECONDS)

        PrivilegeManager.addStatusListener(privListener)
        clipboardManager = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        clipboardManager?.addPrimaryClipChangedListener(clipboardListener)
    }

    private fun ensurePeerDaemonStarted() {
        if (destroyed.get() || activeDaemon != null) return
        // Wait briefly for any previous service teardown to release TCP 48990 before binding.
        runCatching { pendingTeardownLatch?.await(2, TimeUnit.SECONDS) }
        if (destroyed.get() || activeDaemon != null) return
        val storageDir = filesDir.absolutePath
        val prefs = loadPrefs(applicationContext)
        val deviceName = prefs.localDeviceName.trim().ifEmpty { Build.MODEL ?: "PrismLink Android" }
        val daemon = runCatching {
            PrismLinkPeerDaemon.start(
                storageDir = storageDir,
                deviceName = deviceName,
                tcpPort = 48990u,
                collaborationEnabled = prefs.collaborationEnabled,
                callbacks = AndroidCollaborationBridge,
            )
        }.onSuccess {
            collaborationError = null
        }.onFailure { err ->
            collaborationError = err.message ?: "Peer daemon start failed"
        }.getOrNull()
        if (destroyed.get()) {
            runCatching { daemon?.close() }
            return
        }
        synchronized(lifecycleLock) {
            if (destroyed.get() || activeDaemon != null) {
                runCatching { daemon?.close() }
                return
            }
            activeDaemon = daemon
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val prevW = physicalWidth
        val prevH = physicalHeight
        detectPhysicalDisplayMetrics()
        val dimsChanged = physicalWidth != prevW || physicalHeight != prevH
        postToScheduler {
            runCatching {
                activeHostServer?.updateDisplayMetrics(
                    physicalWidth.toUInt(),
                    physicalHeight.toUInt(),
                    lastCaptureReqFps.coerceIn(24, 120).toUInt(),
                )
            }
        }
        // P0-10: When mirroring the physical screen, rebuild the MediaCodec + mirror display on
        // portrait <-> landscape rotation so video orientation and touch coordinates stay locked in sync.
        if (dimsChanged && !loadPrefs(applicationContext).independentVirtualDisplay) {
            val hasPipeline = synchronized(lifecycleLock) { activeHostPipeline != null }
            if (hasPipeline) {
                captureExecutor?.execute {
                    if (destroyed.get()) return@execute
                    val stillMirroring = synchronized(lifecycleLock) { activeHostPipeline != null } &&
                        !loadPrefs(applicationContext).independentVirtualDisplay
                    if (stillMirroring) {
                        startCaptureInternal(
                            reqW = lastCaptureReqW,
                            reqH = lastCaptureReqH,
                            reqFps = lastCaptureReqFps,
                            reqBitrateKbps = lastCaptureReqBitrateKbps,
                            codecWire = lastCaptureReqCodec,
                        )
                    }
                }
            }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val prefsNow = loadPrefs(applicationContext)
        if (!prefsNow.hostEnabled && !prefsNow.collaborationEnabled && intent?.action != ACTION_STOP_RING) {
            stopSelf()
            return START_NOT_STICKY
        }
        when (intent?.action) {
            ACTION_PLAYER -> if (lockscreenInitialized) lockscreen.dispatch(intent)
            ACTION_RING_DEVICE -> triggerFindDeviceRing()
            ACTION_STOP_RING -> stopFindDeviceRing()
            ACTION_SYNC_HOST_STATE -> {
                postToScheduler {
                    val prefs = loadPrefs(applicationContext)
                    ensurePeerDaemonStarted()
                    activeDaemon?.let { daemon ->
                        runCatching {
                            if (daemon.status().collaborationEnabled != prefs.collaborationEnabled) {
                                daemon.setCollaborationEnabled(prefs.collaborationEnabled)
                            }
                        }.onSuccess { collaborationError = null }
                            .onFailure { collaborationError = it.message }
                    }
                    if (!prefs.collaborationEnabled) {
                        clearSyncedClipboardCache(applicationContext)
                    }
                    if (prefs.hostEnabled) {
                        if (PrivilegeManager.status().active) {
                            ensureHostServerStarted()
                        } else {
                            lastHostError = null
                        }
                    } else {
                        stopHostServerInternal()
                    }
                    publishTelemetrySnapshot()
                    publishServiceSnapshot()
                }
            }
            ACTION_REFRESH_PIN -> {
                postToScheduler {
                    refreshPinInternal()
                    publishServiceSnapshot()
                }
            }
            ACTION_RESOLVE_FILE -> {
                val devId = intent.getStringExtra(EXTRA_FILE_DEVICE_ID).orEmpty()
                val transferId = intent.getStringExtra(EXTRA_FILE_TRANSFER_ID).orEmpty()
                val accepted = intent.getBooleanExtra(EXTRA_FILE_ACCEPTED, false)
                if (devId.isNotBlank() && transferId.isNotBlank()) {
                    postToScheduler {
                        runCatching { activeDaemon?.resolveFile(devId, transferId, accepted) }
                        publishServiceSnapshot()
                    }
                }
            }
            ACTION_STOP_SERVICE -> {
                stopSelf()
                return START_NOT_STICKY
            }
        }
        return START_STICKY
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        stopFindDeviceRing()
        stopSelf(startId)
    }

    override fun onDestroy() {
        destroyed.set(true)
        runCatching { notifyAccess(null) }
        runCatching { notifyIncomingFileOffer(null, emptyList()) }
        PrivilegeManager.removeStatusListener(privListener)
        if (systemStateReceiverRegistered) {
            systemStateReceiverRegistered = false
            runCatching { unregisterReceiver(systemStateReceiver) }
        }
        if (networkCallbackRegistered) {
            networkCallbackRegistered = false
            runCatching {
                val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
                cm?.unregisterNetworkCallback(networkCallback)
            }
        }
        stopFindDeviceRing()
        clipboardManager?.removePrimaryClipChangedListener(clipboardListener)
        serviceRunningFlag.set(false)
        if (lockscreenInitialized) lockscreen.close()
        PrismLinkNotificationListener.instance?.clearForwarded()
        clearSyncedClipboardCache(applicationContext)
        val daemonToClose = synchronized(lifecycleLock) {
            if (instance === this) {
                instance = null
                val d = activeDaemon
                activeDaemon = null
                d
            } else null
        }
        latestSnapshot = AndroidHostServiceSnapshot()
        snapshotListeners.forEach { listener -> runCatching { listener(latestSnapshot) } }

        val schedToStop = scheduler
        scheduler = null
        val capToStop = captureExecutor
        captureExecutor = null
        val inToStop = inputExecutor
        inputExecutor = null

        val latch = CountDownLatch(1)
        pendingTeardownLatch = latch
        // Run blocking pipeline/HostServer/Tokio teardown off Android Main Thread to prevent ANR
        // while guaranteeing `stopHostServerInternal()` flushes `releaseAllHeldInputsLocked()`
        // on `inputExecutor` BEFORE executors are shut down (P1-12).
        Thread({
            try {
                runCatching { schedToStop?.shutdownNow() }
                runCatching { capToStop?.shutdownNow() }
                stopHostServerInternal(inputExecOverride = inToStop)
                runCatching { inToStop?.shutdownNow() }
                runCatching { daemonToClose?.close() }
            } finally {
                latch.countDown()
            }
        }, "prismlink-svc-teardown").apply {
            isDaemon = false
            start()
        }
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun detectPhysicalDisplayMetrics() {
        runCatching {
            val wm = getSystemService(Context.WINDOW_SERVICE) as? WindowManager
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && wm != null) {
                val bounds = wm.maximumWindowMetrics.bounds
                if (bounds.width() > 0 && bounds.height() > 0) {
                    physicalWidth = bounds.width()
                    physicalHeight = bounds.height()
                }
                physicalDpi = resources.displayMetrics.densityDpi.coerceIn(160, 640)
            } else {
                val dm: DisplayMetrics = resources.displayMetrics
                if (dm.widthPixels > 0 && dm.heightPixels > 0) {
                    physicalWidth = dm.widthPixels
                    physicalHeight = dm.heightPixels
                    physicalDpi = dm.densityDpi.coerceIn(160, 640)
                }
            }
        }
    }

    private fun registerHostNsdService(hostId: String, hostName: String, tcpPort: Int, udpPort: Int) {
        unregisterHostNsdService()
        if (tcpPort <= 0) return
        runCatching {
            val mgr = applicationContext.getSystemService(Context.NSD_SERVICE) as? NsdManager ?: return
            val info = NsdServiceInfo().apply {
                serviceName = hostName.take(48).ifBlank { "PrismLink Android" }
                serviceType = "_prismlink._tcp."
                port = tcpPort
                setAttribute("host_id", hostId)
                setAttribute("os", "android")
                setAttribute("udp_port", udpPort.toString())
                setAttribute("peer_port", "48990")
                setAttribute("ver", "1")
            }
            val listener = object : NsdManager.RegistrationListener {
                override fun onServiceRegistered(serviceInfo: NsdServiceInfo) {}
                override fun onRegistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {}
                override fun onServiceUnregistered(serviceInfo: NsdServiceInfo) {}
                override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {}
            }
            nsdManager = mgr
            nsdRegistrationListener = listener
            mgr.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener)
        }
    }

    private fun unregisterHostNsdService() {
        val mgr = nsdManager
        val listener = nsdRegistrationListener
        nsdManager = null
        nsdRegistrationListener = null
        if (mgr != null && listener != null) {
            runCatching { mgr.unregisterService(listener) }
        }
    }

    private fun ensureHostServerStarted() {
        runCatching { pendingTeardownLatch?.await(2, TimeUnit.SECONDS) }
        synchronized(lifecycleLock) {
            if (destroyed.get() || activeHostServer != null) return
        }
        val priv = PrivilegeManager.status()
        if (!priv.active || PrivilegeManager.activeBinder() == null) {
            return
        }
        detectPhysicalDisplayMetrics()
        val hostName = loadPrefs(applicationContext).localDeviceName.trim()
            .ifEmpty { Build.MODEL?.takeIf { it.isNotBlank() } ?: "PrismLink Android" }
        val controlCb = object : AndroidHostControlCallback {
            override fun onStartCapture(
                width: UInt,
                height: UInt,
                fps: UInt,
                bitrateKbps: UInt,
                codec: String,
            ) {
                captureExecutor?.execute {
                    if (destroyed.get()) return@execute
                    startCaptureInternal(
                        reqW = width.toInt(),
                        reqH = height.toInt(),
                        reqFps = fps.toInt(),
                        reqBitrateKbps = bitrateKbps.toInt(),
                        codecWire = codec,
                    )
                }
            }

            override fun onReconfigureCapture(
                width: UInt,
                height: UInt,
                fps: UInt,
                bitrateKbps: UInt,
                codec: String,
            ) {
                captureExecutor?.execute {
                    if (destroyed.get()) return@execute
                    startCaptureInternal(
                        reqW = width.toInt(),
                        reqH = height.toInt(),
                        reqFps = fps.toInt(),
                        reqBitrateKbps = bitrateKbps.toInt(),
                        codecWire = codec,
                    )
                }
            }

            override fun onRequestSyncFrame() {
                // Intentionally handled exclusively on `AndroidHostPipeline`'s single video thread via
                // `takeIdrRequested()` (<=10ms) to avoid concurrent `MediaCodec.setParameters` vs `release()`.
            }

            override fun onSetBitrate(bitrateKbps: UInt) {
                // Intentionally handled exclusively on `AndroidHostPipeline`'s single video thread via
                // `targetBitrateKbps()` to avoid concurrent `MediaCodec.setParameters` vs `release()`.
            }

            override fun onStopCapture() {
                captureExecutor?.execute {
                    stopCaptureInternal()
                }
            }
        }

        val pendingPointerMove = java.util.concurrent.atomic.AtomicReference<Triple<Float, Float, Int>?>(null)
        val pointerMoveScheduled = java.util.concurrent.atomic.AtomicBoolean(false)
        val flushPendingPointerMove: () -> Unit = {
            val move = pendingPointerMove.getAndSet(null)
            if (move != null) {
                handleRemotePointerMove(move.first, move.second, move.third)
            }
        }
        val inputCb = object : AndroidHostInputCallback {
            override fun onKeyEvent(hidUsage: UShort, pressed: Boolean, displayId: UInt) {
                inputExecutor?.execute {
                    handleRemoteKey(hidUsage.toInt(), pressed, displayId.toInt())
                }
            }

            override fun onPointerMove(normX: Float, normY: Float, displayId: UInt) {
                pendingPointerMove.set(Triple(normX, normY, displayId.toInt()))
                if (pointerMoveScheduled.compareAndSet(false, true)) {
                    inputExecutor?.execute {
                        pointerMoveScheduled.set(false)
                        flushPendingPointerMove()
                    }
                }
            }

            override fun onPointerButton(button: String, pressed: Boolean, displayId: UInt) {
                inputExecutor?.execute {
                    flushPendingPointerMove()
                    handleRemotePointerButton(button, pressed, displayId.toInt())
                }
            }

            override fun onScroll(dx: Float, dy: Float, displayId: UInt) {
                inputExecutor?.execute {
                    flushPendingPointerMove()
                    handleRemoteScroll(dx, dy, displayId.toInt())
                }
            }

            override fun onTextPaste(utf8Text: String, displayId: UInt) {
                inputExecutor?.execute {
                    handleRemoteTextPaste(utf8Text, displayId.toInt())
                }
            }

            override fun onReleaseAllInputs(displayId: UInt) {
                pendingPointerMove.set(null)
                inputExecutor?.execute {
                    pendingPointerMove.set(null)
                    releaseAllHeldInputsLocked(displayId.toInt())
                }
            }

            override fun onSpecialAction(action: String, displayId: UInt) {
                inputExecutor?.execute {
                    handleRemoteSpecialAction(action, displayId.toInt())
                }
            }
        }

        val started = runCatching {
            PrismLinkAndroidHostServer.start(
                storageDir = filesDir.absolutePath,
                hostName = hostName,
                tcpPort = 48989u,
                udpPort = 48989u,
                displayWidth = physicalWidth.toUInt(),
                displayHeight = physicalHeight.toUInt(),
                displayFps = 60u,
                privilegeTier = priv.tier.rustWireName,
                controlCb = controlCb,
                inputCb = inputCb,
            )
        }
        val srv = started.getOrNull()
        if (srv != null) {
            val accepted = synchronized(lifecycleLock) {
                if (destroyed.get() || activeHostServer != null) {
                    false
                } else {
                    activeHostServer = srv
                    true
                }
            }
            if (!accepted) {
                runCatching { srv.stop() }
                runCatching { srv.close() }
                return
            }
            lastHostError = null
            runCatching {
                val st = srv.status()
                registerHostNsdService(st.hostId, hostName, st.tcpPort.toInt(), st.udpPort.toInt())
            }
            // Security (P0-1): NEVER auto-mint a PIN on startup; operator mints on demand in UI.
            val lan = cachedLanIpv4.ifEmpty { resolveLanIpv4().also { cachedLanIpv4 = it } }
            updateForegroundNotification(localized("本机被控已启用", "Host active") + " ($lan:48989)")
        } else {
            lastHostError = "Host start failed: ${started.exceptionOrNull()?.message}"
        }
    }

    private fun stopHostServerInternal(inputExecOverride: ExecutorService? = null) {
        stopCaptureInternal(inputExecOverride = inputExecOverride)
        unregisterHostNsdService()
        val srv = synchronized(lifecycleLock) {
            val s = activeHostServer
            activeHostServer = null
            s
        }
        currentPin = ""
        currentPinExpiresUnixSecs = 0L
        currentPairingUri = ""
        if (srv != null) {
            runCatching { srv.stop() }
            runCatching { srv.close() }
        }
        if (!destroyed.get()) {
            updateForegroundNotification(localized("后台服务运行中", "Background service active"))
        }
    }

    private fun startCaptureInternal(
        reqW: Int,
        reqH: Int,
        reqFps: Int,
        reqBitrateKbps: Int,
        codecWire: String,
    ) {
        val srv = activeHostServer ?: return
        val binder = PrivilegeManager.activeBinder() ?: run {
            srv.notifyCaptureFailed("Privileged daemon is not active")
            return
        }
        lastCaptureReqW = reqW
        lastCaptureReqH = reqH
        lastCaptureReqFps = reqFps
        lastCaptureReqBitrateKbps = reqBitrateKbps
        lastCaptureReqCodec = codecWire
        val prefs = loadPrefs(applicationContext)
        // Always refresh live physical screen metrics (handles portrait <-> landscape rotations)
        detectPhysicalDisplayMetrics()

        // Preserve Android display aspect ratio when mirroring physical screen, honoring host maxEdge/maxFps/codec prefs
        val prefMaxEdge = if (prefs.maxResolutionEdge > 0) prefs.maxResolutionEdge.coerceIn(720, 2560) else 2560
        val (targetW, targetH) = if (prefs.independentVirtualDisplay) {
            reqW.coerceIn(480, prefMaxEdge) to reqH.coerceIn(480, prefMaxEdge)
        } else {
            val baseW = physicalWidth.coerceAtLeast(360)
            val baseH = physicalHeight.coerceAtLeast(360)
            val maxEdge = minOf(maxOf(reqW, reqH).coerceIn(720, 2560), prefMaxEdge)
            val curMax = maxOf(baseW, baseH)
            if (curMax > maxEdge) {
                val scale = maxEdge.toFloat() / curMax.toFloat()
                ((baseW * scale).toInt() and 15.inv()).coerceAtLeast(360) to
                    ((baseH * scale).toInt() and 15.inv()).coerceAtLeast(360)
            } else {
                (baseW and 15.inv()).coerceAtLeast(360) to (baseH and 15.inv()).coerceAtLeast(360)
            }
        }

        val effectiveCodec = when (prefs.preferredCodec.lowercase()) {
            "hevc", "h265" -> MediaFormat.MIMETYPE_VIDEO_HEVC
            "h264", "avc" -> MediaFormat.MIMETYPE_VIDEO_AVC
            else -> when (codecWire.lowercase()) {
                "hevc", "h265" -> MediaFormat.MIMETYPE_VIDEO_HEVC
                else -> MediaFormat.MIMETYPE_VIDEO_AVC
            }
        }
        val cappedFps = minOf(reqFps.coerceIn(24, 120), prefs.maxFps.coerceIn(24, 120))
        val config = AndroidHostSessionConfig(
            width = targetW.coerceAtLeast(360),
            height = targetH.coerceAtLeast(360),
            densityDpi = physicalDpi,
            fps = cappedFps,
            bitrateKbps = reqBitrateKbps.coerceIn(1_500, 60_000),
            codecMime = effectiveCodec,
            independentVirtualDisplay = prefs.independentVirtualDisplay,
            turnOffPhysicalScreen = prefs.turnOffPhysicalScreen,
            enableAudioCapture = prefs.enableAudioCapture,
            audioFrameDurationMs = 10,
        )

        synchronized(lifecycleLock) {
            activeHostPipeline?.stop()
            activeHostPipeline = null
        }
        if (destroyed.get()) return

        val pipeline = AndroidHostPipeline(binder, srv.asFrameSink())
        val outcome = pipeline.start(config)
        if (outcome.started) {
            val accepted = synchronized(lifecycleLock) {
                if (destroyed.get() || activeHostServer == null) {
                    false
                } else {
                    activeHostPipeline = pipeline
                    true
                }
            }
            if (!accepted) {
                runCatching { pipeline.stop() }
                return
            }
            val actualW = if (outcome.actualWidth > 0) outcome.actualWidth else config.width
            val actualH = if (outcome.actualHeight > 0) outcome.actualHeight else config.height
            activeStreamWidth = actualW
            activeStreamHeight = actualH
            // CRITICAL (Conc P0-1): On Android 14+, mirroring physical screen creates a mirror
            // VirtualDisplay with `displayId > 0`, which owns zero windows; ALL input for physical
            // mirror MUST target `displayId = 0`, while independent VirtualDisplay targets `outcome.displayId`.
            val inputDisplayId = if (prefs.independentVirtualDisplay) {
                outcome.displayId.coerceAtLeast(0)
            } else {
                0
            }
            srv.setActiveDisplayId(inputDisplayId.toUInt())
            val inputDimW = if (inputDisplayId == 0) physicalWidth else actualW
            val inputDimH = if (inputDisplayId == 0) physicalHeight else actualH
            srv.updateDisplayMetrics(inputDimW.toUInt(), inputDimH.toUInt(), config.fps.toUInt())
            lastHostError = null
            updateForegroundNotification(
                if (prefs.independentVirtualDisplay) {
                    localized("正在传输独立虚拟显示器", "Streaming independent virtual display") + " (ID ${outcome.displayId})"
                } else {
                    localized("正在传输本机屏幕", "Streaming Android screen") + " (${actualW}x${actualH})"
                },
            )
        } else {
            val errMsg = outcome.audioDegradedReason ?: "Capture pipeline start failed"
            runCatching { pipeline.stop() }
            runCatching { srv.notifyCaptureFailed(errMsg) }
            lastHostError = errMsg
        }
        publishServiceSnapshot()
    }

    private fun stopCaptureInternal(inputExecOverride: ExecutorService? = null) {
        val currentDisplayId = activeHostServer?.status()?.activeDisplayId?.toInt() ?: 0
        // Atomically release any held keys/touches on `inputExecutor` BEFORE releasing VirtualDisplay
        val inExec = inputExecOverride ?: inputExecutor
        if (inExec != null && !inExec.isShutdown) {
            val latch = CountDownLatch(1)
            runCatching {
                inExec.execute {
                    try {
                        releaseAllHeldInputsLocked(currentDisplayId)
                    } finally {
                        latch.countDown()
                    }
                }
                latch.await(200L, TimeUnit.MILLISECONDS)
            }
        }

        val pipeline = synchronized(lifecycleLock) {
            val p = activeHostPipeline
            activeHostPipeline = null
            p
        }
        if (pipeline != null) {
            runCatching { pipeline.stop() }
        }
        runCatching { activeHostServer?.setActiveDisplayId(0u) }
        if (!destroyed.get() && activeHostServer != null) {
            updateForegroundNotification(localized("本机被控已启用", "Host active") + " (${resolveLanIpv4()}:48989)")
        }
        publishServiceSnapshot()
    }

    private fun recomputeModifierMetaState(): Int {
        var meta = 0
        for (hid in heldModifierHids) {
            meta = meta or AndroidHidToKeycode.modifierMaskForHid(hid)
        }
        return meta
    }

    private fun releaseAllHeldInputsLocked(displayId: Int) {
        val binder = PrivilegeManager.activeBinder()
        if (leftButtonHeld) {
            leftButtonHeld = false
            if (binder != null) {
                runCatching {
                    binder.injectMotionEvent(MotionEvent.ACTION_CANCEL, cursorPxX, cursorPxY, 0, displayId)
                }
            }
        }
        if (heldKeyCodes.isNotEmpty() && binder != null) {
            for (kc in heldKeyCodes.toList()) {
                runCatching { binder.injectKeyEvent(kc, KeyEvent.ACTION_UP, 0, displayId) }
            }
        }
        heldKeyCodes.clear()
        heldModifierHids.clear()
        modifierMetaState = 0
    }

    private fun handleRemoteSpecialAction(action: String, displayId: Int) {
        val binder = PrivilegeManager.activeBinder() ?: return
        if (action == "android_toggle_screen_off") {
            val prefs = loadPrefs(applicationContext)
            val nextOff = !prefs.turnOffPhysicalScreen
            savePrefs(applicationContext, prefs.copy(turnOffPhysicalScreen = nextOff))
            val pipeline = synchronized(lifecycleLock) { activeHostPipeline }
            if (pipeline != null) {
                pipeline.setPhysicalScreenOff(nextOff)
            } else {
                val mode = if (nextOff) com.crackrammer.prismlink.daemon.compat.PowerCompat.POWER_MODE_OFF
                else com.crackrammer.prismlink.daemon.compat.PowerCompat.POWER_MODE_NORMAL
                runCatching { binder.setPhysicalDisplayPowerMode(mode) }
            }
            publishServiceSnapshot()
            return
        }
        val keyCode = when (action) {
            "android_back" -> KeyEvent.KEYCODE_BACK
            "android_home" -> KeyEvent.KEYCODE_HOME
            "android_recents" -> KeyEvent.KEYCODE_APP_SWITCH
            "android_power" -> KeyEvent.KEYCODE_POWER
            "android_volume_up" -> KeyEvent.KEYCODE_VOLUME_UP
            "android_volume_down" -> KeyEvent.KEYCODE_VOLUME_DOWN
            "android_notifications" -> KeyEvent.KEYCODE_NOTIFICATION
            else -> return
        }
        runCatching {
            binder.injectKeyEvent(keyCode, KeyEvent.ACTION_DOWN, 0, displayId)
            binder.injectKeyEvent(keyCode, KeyEvent.ACTION_UP, 0, displayId)
        }
    }

    private fun handleRemoteKey(hidUsage: Int, pressed: Boolean, displayId: Int) {
        val binder = PrivilegeManager.activeBinder() ?: return
        val modBit = AndroidHidToKeycode.modifierMaskForHid(hidUsage)
        if (modBit != 0) {
            if (pressed) {
                heldModifierHids.add(hidUsage)
            } else {
                heldModifierHids.remove(hidUsage)
            }
            modifierMetaState = recomputeModifierMetaState()
        }
        val keyCode = AndroidHidToKeycode.hidUsageToAndroidKeyCode(hidUsage)
        if (keyCode == KeyEvent.KEYCODE_UNKNOWN) return
        if (pressed) {
            heldKeyCodes.add(keyCode)
        } else {
            heldKeyCodes.remove(keyCode)
        }
        val action = if (pressed) KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP
        runCatching {
            binder.injectKeyEvent(keyCode, action, modifierMetaState, displayId)
        }
    }

    private fun handleRemotePointerMove(normX: Float, normY: Float, displayId: Int) {
        val binder = PrivilegeManager.activeBinder() ?: return
        if (!normX.isFinite() || !normY.isFinite()) return
        // CRITICAL (Conc P0-1): Physical mirror (`displayId == 0`) injects onto the full physical
        // display coordinate space; independent VirtualDisplay (`displayId > 0`) uses its own bounds.
        val w = (if (displayId == 0) physicalWidth else activeStreamWidth).coerceAtLeast(1).toFloat()
        val h = (if (displayId == 0) physicalHeight else activeStreamHeight).coerceAtLeast(1).toFloat()
        cursorPxX = (normX.coerceIn(0f, 1f) * (w - 1f)).coerceIn(0f, w - 1f)
        cursorPxY = (normY.coerceIn(0f, 1f) * (h - 1f)).coerceIn(0f, h - 1f)
        val action = if (leftButtonHeld) MotionEvent.ACTION_MOVE else MotionEvent.ACTION_HOVER_MOVE
        val btnState = if (leftButtonHeld) MotionEvent.BUTTON_PRIMARY else 0
        runCatching {
            binder.injectMotionEvent(action, cursorPxX, cursorPxY, btnState, displayId)
        }
    }

    private fun handleRemotePointerButton(button: String, pressed: Boolean, displayId: Int) {
        val binder = PrivilegeManager.activeBinder() ?: return
        when (button) {
            "left" -> {
                leftButtonHeld = pressed
                val action = if (pressed) MotionEvent.ACTION_DOWN else MotionEvent.ACTION_UP
                val btnState = if (pressed) MotionEvent.BUTTON_PRIMARY else 0
                runCatching {
                    binder.injectMotionEvent(action, cursorPxX, cursorPxY, btnState, displayId)
                }
            }
            "right", "back" -> {
                if (pressed) heldKeyCodes.add(KeyEvent.KEYCODE_BACK) else heldKeyCodes.remove(KeyEvent.KEYCODE_BACK)
                val action = if (pressed) KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP
                runCatching { binder.injectKeyEvent(KeyEvent.KEYCODE_BACK, action, 0, displayId) }
            }
            "middle" -> {
                if (pressed) heldKeyCodes.add(KeyEvent.KEYCODE_HOME) else heldKeyCodes.remove(KeyEvent.KEYCODE_HOME)
                val action = if (pressed) KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP
                runCatching { binder.injectKeyEvent(KeyEvent.KEYCODE_HOME, action, 0, displayId) }
            }
            "forward" -> {
                if (pressed) heldKeyCodes.add(KeyEvent.KEYCODE_APP_SWITCH) else heldKeyCodes.remove(KeyEvent.KEYCODE_APP_SWITCH)
                val action = if (pressed) KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP
                runCatching { binder.injectKeyEvent(KeyEvent.KEYCODE_APP_SWITCH, action, 0, displayId) }
            }
        }
    }

    private fun handleRemoteScroll(dx: Float, dy: Float, displayId: Int) {
        val binder = PrivilegeManager.activeBinder() ?: return
        if (!dx.isFinite() || !dy.isFinite()) return
        runCatching {
            binder.injectScrollEvent(cursorPxX, cursorPxY, dx.coerceIn(-12f, 12f), dy.coerceIn(-12f, 12f), displayId)
        }
    }

    private fun handleRemoteTextPaste(utf8Text: String, displayId: Int) {
        val binder = PrivilegeManager.activeBinder() ?: return
        if (utf8Text.isEmpty()) return
        // Security (P1-1):
        // 1. Tag ClipData EXTRA_IS_SENSITIVE=true + SHA-256 suppress hash so clipboardListener NEVER
        //    re-broadcasts remotely typed text to paired peers or exposes it in Android 13+ overlay.
        // 2. Synchronously wait for setPrimaryClip() via CountDownLatch; ABORT Ctrl+V if clipboard
        //    update failed so we NEVER accidentally paste a pre-existing password/OTP from the phone!
        suppressNextClipboardHash(utf8Text)
        val latch = CountDownLatch(1)
        val clipApplied = AtomicBoolean(false)
        mainHandler.post {
            try {
                val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                if (cm != null) {
                    val clip = ClipData.newPlainText("PrismLink Input", utf8Text).apply {
                        description.extras = PersistableBundle().apply {
                            putBoolean(ANDROID_EXTRA_IS_SENSITIVE, true)
                        }
                    }
                    cm.setPrimaryClip(clip)
                    clipApplied.set(true)
                }
            } catch (_: Throwable) {
                clipApplied.set(false)
            } finally {
                latch.countDown()
            }
        }
        val completed = runCatching { latch.await(250L, TimeUnit.MILLISECONDS) }.getOrDefault(false)
        if (!completed || !clipApplied.get()) {
            return
        }
        val ctrlMeta = KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_LEFT_ON
        runCatching {
            binder.injectKeyEvent(KeyEvent.KEYCODE_V, KeyEvent.ACTION_DOWN, ctrlMeta, displayId)
            binder.injectKeyEvent(KeyEvent.KEYCODE_V, KeyEvent.ACTION_UP, ctrlMeta, displayId)
        }
    }

    private fun refreshPinInternal() {
        val srv = activeHostServer ?: return
        runCatching { srv.issuePairingPin() }.onSuccess { pinInfo ->
            currentPin = pinInfo.pin
            currentPinExpiresUnixSecs = pinInfo.expiresUnixSecs.toLong()
            currentPairingUri = pinInfo.pairingUri
        }
    }

    private fun drainDaemonUiEvents(): Boolean {
        val daemon = activeDaemon ?: return false
        var any = false
        for (i in 0 until 16) {
            val ev = runCatching { daemon.pollUiEvent() }.getOrNull() ?: break
            any = true
            runCatching {
                val obj = JSONObject(ev.eventJson)
                when {
                    obj.has("FindDeviceRing") -> {
                        val ring = obj.getJSONObject("FindDeviceRing")
                        if (ring.optBoolean("stop", false)) {
                            stopFindDeviceRing()
                        } else {
                            triggerFindDeviceRing()
                        }
                    }
                    obj.optString("type") == "url_or_text_shared" -> {
                        val text = obj.optString("content").take(4096)
                        if (text.isNotEmpty()) {
                            sharedItems.addFirst(PeerShare(obj.optString("from_device_id"), obj.optBoolean("is_url"), text))
                            while (sharedItems.size > 12) sharedItems.removeLast()
                        }
                    }
                    obj.optString("type") == "ring_requested" -> {
                        if (obj.optBoolean("stop", false)) {
                            stopFindDeviceRing()
                        } else {
                            triggerFindDeviceRing()
                        }
                    }
                }
            }
        }
        return any
    }

    private fun publishTelemetrySnapshot() {
        val daemon = activeDaemon ?: return
        val pctByte = if (cachedBatteryPct in 0..100) cachedBatteryPct.toUByte() else 255u.toUByte()
        val privStatus = PrivilegeManager.status()
        val tierWire = when (privStatus.tier) {
            PrivilegeTier.TIER2_ROOT -> "root"
            PrivilegeTier.TIER1_SHIZUKU -> "shizuku"
            PrivilegeTier.TIER1_WIRELESS_ADB -> "shell_adb"
            PrivilegeTier.NONE -> "none"
        }
        val hostReady = activeHostServer?.status()?.running == true
        runCatching {
            daemon.updateLocalTelemetry(
                batteryPercent = pctByte,
                isCharging = cachedCharging,
                networkType = cachedNetworkType,
                remoteHostReady = hostReady,
                androidHostTier = tierWire,
                screenLocked = cachedScreenLocked,
            )
        }
    }

    private fun publishBackgroundAlertsOnly(hadEvents: Boolean) {
        val srv = activeHostServer
        val daemon = activeDaemon
        val nowUnix = System.currentTimeMillis() / 1000L
        if (srv == null || (currentPinExpiresUnixSecs in 1L..nowUnix)) {
            currentPin = ""
            currentPinExpiresUnixSecs = 0L
            currentPairingUri = ""
        }
        if (srv != null) {
            val approvals = runCatching { srv.listPendingApprovals() }.getOrNull().orEmpty()
            val attempts = runCatching { srv.listPairingAttempts() }.getOrNull().orEmpty()
            val prev = latestSnapshot
            val probeState = prev.copy(
                hostServerRunning = true,
                pendingApprovals = approvals,
            )
            val alert = accessAlert(accessAlerts, probeState, attempts)
            if (prev.accessAlert?.key != alert?.key) {
                latestSnapshot = probeState.copy(accessAlert = alert)
                mainHandler.post { if (!destroyed.get() && instance === this) runCatching { notifyAccess(alert) } }
            }
        }
        if (daemon != null && (hadEvents || lastNotifiedFileOfferKey != null)) {
            val pendingFiles = runCatching { daemon.pendingFiles() }.getOrNull().orEmpty()
            val firstOffer = pendingFiles.firstOrNull()
            val offerKey = firstOffer?.let { "${it.deviceId}:${it.transferId}:${pendingFiles.size}" }
            if (offerKey != lastNotifiedFileOfferKey) {
                lastNotifiedFileOfferKey = offerKey
                val peers = if (firstOffer != null) {
                    runCatching { daemon.listPairedDevices() }.getOrNull().orEmpty()
                } else {
                    emptyList()
                }
                mainHandler.post {
                    if (!destroyed.get() && instance === this) {
                        runCatching { notifyIncomingFileOffer(firstOffer, peers) }
                    }
                }
            }
        }
    }

    private fun publishServiceSnapshot() {
        val srv = activeHostServer
        val srvStatus = runCatching { srv?.status() }.getOrNull()
        val daemon = activeDaemon
        val daemonStatus = runCatching { daemon?.status() }.getOrNull()
        val nowUnix = System.currentTimeMillis() / 1000L
        // Security (P0-1) & UX (P1-1): NEVER auto-mint a new PIN in the background; immediately
        // clear any expired or already-consumed one-time PIN so UI never displays stale credentials.
        if (srv == null || srvStatus?.activePinValid != true ||
            (currentPinExpiresUnixSecs in 1L..nowUnix)
        ) {
            currentPin = ""
            currentPinExpiresUnixSecs = 0L
            currentPairingUri = ""
        }
        val sync = daemonStatus?.collaborationEnabled == true
        val peers = runCatching { daemon?.listPairedDevices() }.getOrNull().orEmpty()
        val revokedIds = peers.filter { it.revoked }.mapTo(HashSet()) { it.deviceId }
        val trusted = peers.filterNot { it.revoked }.associateBy { it.deviceId }
        if (!sync) sharedItems.clear()
        sharedItems.removeAll { share ->
            val permission = if (share.isUrl) "files.receive.url" else "files.receive.text"
            trusted[share.deviceId]?.acl?.permits(permission) != true
        }
        val history = if (sync) runCatching { daemon?.listClipboardHistory() }.getOrNull().orEmpty() else emptyList()
        val state = AndroidHostServiceSnapshot(
            collaborationRunning = sync,
            collaborationError = collaborationError,
            players = if (sync) runCatching { daemon?.listPlayers() }.getOrNull().orEmpty() else emptyList(),
            pendingFiles = if (sync) runCatching { daemon?.pendingFiles() }.getOrNull().orEmpty() else emptyList(),
            notifications = if (sync) runCatching { daemon?.listNotifications() }.getOrNull().orEmpty() else emptyList(),
            lockscreenTarget = if (lockscreenInitialized) lockscreen.target else null,
            sharedItems = sharedItems.toList(),
            serviceRunning = serviceRunningFlag.get(),
            hostDesiredEnabled = loadPrefs(applicationContext).hostEnabled,
            hostServerRunning = srvStatus?.running == true,
            capturing = runCatching { srv?.isCapturing() }.getOrNull() == true,
            hostId = srvStatus?.hostId.orEmpty(),
            shortFingerprint = srvStatus?.shortFingerprint.orEmpty(),
            peerDeviceId = daemonStatus?.deviceId.orEmpty(),
            peerDeviceName = daemonStatus?.deviceName.orEmpty().ifBlank { Build.MODEL ?: "PrismLink Android" },
            hostTcpPort = srvStatus?.tcpPort?.toInt() ?: 48989,
            hostUdpPort = srvStatus?.udpPort?.toInt() ?: 48989,
            peerTcpPort = daemonStatus?.listenPort?.toInt() ?: 48990,
            lanIp = cachedLanIpv4.ifEmpty { resolveLanIpv4().also { cachedLanIpv4 = it } },
            pin = currentPin,
            pinExpiresUnixSecs = currentPinExpiresUnixSecs,
            pairingUri = currentPairingUri,
            activeSessionCount = srvStatus?.activeSessionCount?.toInt() ?: 0,
            activeDisplayId = srvStatus?.activeDisplayId?.toInt() ?: 0,
            audioDegraded = srvStatus?.audioDegraded == true,
            audioDegradedReason = srvStatus?.audioDegradedReason,
            lastError = lastHostError,
            privilegeStatus = PrivilegeManager.status(),
            pendingApprovals = runCatching { srv?.listPendingApprovals() }.getOrNull().orEmpty(),
            authorizedClients = runCatching { srv?.listAuthorizedClients() }.getOrNull().orEmpty()
                .filterNot { it.clientId in revokedIds },
            pairedPeers = peers,
            clipboardHistory = history.filter { item ->
                val kind = if (item.mimeType.startsWith("image/")) "image" else "text"
                if (item.originDeviceId == daemonStatus?.deviceId) {
                    trusted.values.any { it.acl.permits("clipboard.send.$kind") }
                } else {
                    trusted[item.originDeviceId]?.acl?.permits("clipboard.receive.$kind") == true
                }
            },
        )
        if (destroyed.get() || instance !== this) return
        val attempts = runCatching { srv?.listPairingAttempts() }.getOrNull().orEmpty()
        val alert = accessAlert(accessAlerts, state, attempts)
        val snap = state.copy(accessAlert = alert)
        if (latestSnapshot.accessAlert?.key != alert?.key) {
            mainHandler.post { if (!destroyed.get() && instance === this) runCatching { notifyAccess(alert) } }
        }
        val firstOffer = snap.pendingFiles.firstOrNull()
        val offerKey = firstOffer?.let { "${it.deviceId}:${it.transferId}:${snap.pendingFiles.size}" }
        if (offerKey != lastNotifiedFileOfferKey) {
            lastNotifiedFileOfferKey = offerKey
            mainHandler.post {
                if (!destroyed.get() && instance === this) {
                    runCatching { notifyIncomingFileOffer(firstOffer, snap.pairedPeers) }
                }
            }
        }
        latestSnapshot = snap
        if (!snap.canSend("notifications.send.post")) PrismLinkNotificationListener.instance?.clearForwarded()
        if (lockscreenInitialized) {
            mainHandler.post { if (!destroyed.get()) lockscreen.update(snap) }
        }
        snapshotListeners.forEach { listener -> runCatching { listener(snap) } }
    }

    private fun triggerFindDeviceRing() {
        stopFindDeviceRing()
        runCatching {
            val uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
            val rt = RingtoneManager.getRingtone(applicationContext, uri)
            activeRingtone = rt
            rt?.play()
            ringStopFuture = scheduler?.schedule({ stopFindDeviceRing() }, 15, TimeUnit.SECONDS)
        }
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                val vm = getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager
                vm?.defaultVibrator?.vibrate(
                    VibrationEffect.createWaveform(longArrayOf(0, 400, 250, 400), -1),
                )
            } else {
                @Suppress("DEPRECATION")
                val v = getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
                v?.vibrate(VibrationEffect.createWaveform(longArrayOf(0, 400, 250, 400), -1))
            }
        }
    }

    private fun stopFindDeviceRing() {
        ringStopFuture?.cancel(false)
        ringStopFuture = null
        runCatching { activeRingtone?.stop() }
        activeRingtone = null
    }

    internal fun localized(zh: String, en: String): String {
        val prefs = getSharedPreferences("prismlink_ui_prefs", Context.MODE_PRIVATE)
        return when (prefs.getString("lang", null)) {
            "ZhCn" -> zh
            "En" -> en
            else -> if (java.util.Locale.getDefault().language == "zh") zh else en
        }
    }

    private fun notifyIncomingFileOffer(offer: AndroidFileOffer?, peers: List<AndroidPairedPeer>) {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        if (offer == null) {
            manager.cancel(FILE_OFFER_NOTIFICATION_ID)
            return
        }
        if (!manager.areNotificationsEnabled()) return
        manager.createNotificationChannel(
            NotificationChannel(
                FILE_OFFER_CHANNEL_ID,
                localized("收到的文件传输请求", "Incoming file offers"),
                NotificationManager.IMPORTANCE_HIGH,
            ),
        )
        val sender = peers.find { it.deviceId == offer.deviceId }?.displayName?.ifBlank { null }
            ?: offer.deviceId.take(12)
        val sizeText = android.text.format.Formatter.formatFileSize(this, offer.totalBytes.toLong())
        val openIntent = Intent(this, MainActivity::class.java).apply {
            action = OPEN_COLLABORATION
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openPi = PendingIntent.getActivity(
            this,
            FILE_OFFER_NOTIFICATION_ID,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val acceptIntent = Intent(this, PrismLinkPeerService::class.java).apply {
            action = ACTION_RESOLVE_FILE
            putExtra(EXTRA_FILE_DEVICE_ID, offer.deviceId)
            putExtra(EXTRA_FILE_TRANSFER_ID, offer.transferId)
            putExtra(EXTRA_FILE_ACCEPTED, true)
        }
        val rejectIntent = Intent(this, PrismLinkPeerService::class.java).apply {
            action = ACTION_RESOLVE_FILE
            putExtra(EXTRA_FILE_DEVICE_ID, offer.deviceId)
            putExtra(EXTRA_FILE_TRANSFER_ID, offer.transferId)
            putExtra(EXTRA_FILE_ACCEPTED, false)
        }
        val acceptPi = PendingIntent.getService(
            this,
            FILE_OFFER_NOTIFICATION_ID + 1,
            acceptIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val rejectPi = PendingIntent.getService(
            this,
            FILE_OFFER_NOTIFICATION_ID + 2,
            rejectIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val notif = NotificationCompat.Builder(this, FILE_OFFER_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_prismlink)
            .setContentTitle(localized("$sender 发来文件", "File from $sender"))
            .setContentText("${offer.filename} ($sizeText)")
            .setContentIntent(openPi)
            .addAction(0, localized("接收", "Accept"), acceptPi)
            .addAction(0, localized("拒绝", "Reject"), rejectPi)
            .setAutoCancel(true)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .build()
        manager.notify(FILE_OFFER_NOTIFICATION_ID, notif)
    }

    private fun updateForegroundNotification(text: String) {
        runCatching {
            val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            nm?.notify(SERVICE_NOTIFICATION_ID, buildForegroundNotification(text))
        }
    }

    private fun buildForegroundNotification(text: String): Notification {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val channel = NotificationChannel(
            SERVICE_CHANNEL_ID,
            localized("PrismLink 后台协同与被控", "PrismLink Background Sync & Host"),
            NotificationManager.IMPORTANCE_LOW,
        )
        nm.createNotificationChannel(channel)
        val openIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val contentPi = PendingIntent.getActivity(
            this,
            0,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, SERVICE_CHANNEL_ID)
            .setSmallIcon(android.R.drawable.stat_notify_sync)
            .setContentTitle("PrismLink")
            .setContentText(text)
            .setContentIntent(contentPi)
            .setOngoing(true)
            .build()
    }

    companion object {
        const val SERVICE_CHANNEL_ID = "prismlink_peer_daemon"
        const val SERVICE_NOTIFICATION_ID = 48990
        const val FILE_OFFER_CHANNEL_ID = "prismlink_file_offers"
        const val FILE_OFFER_NOTIFICATION_ID = 48994
        const val OPEN_COLLABORATION = "com.crackrammer.prismlink.OPEN_COLLABORATION"
        const val ACTION_PLAYER = "com.crackrammer.prismlink.ACTION_PLAYER"
        const val ACTION_RING_DEVICE = "com.crackrammer.prismlink.ACTION_RING_DEVICE"
        const val ACTION_STOP_RING = "com.crackrammer.prismlink.ACTION_STOP_RING"
        const val ACTION_SYNC_HOST_STATE = "com.crackrammer.prismlink.ACTION_SYNC_HOST_STATE"
        const val ACTION_REFRESH_PIN = "com.crackrammer.prismlink.ACTION_REFRESH_PIN"
        const val ACTION_RESOLVE_FILE = "com.crackrammer.prismlink.ACTION_RESOLVE_FILE"
        const val ACTION_STOP_SERVICE = "com.crackrammer.prismlink.ACTION_STOP_SERVICE"
        const val EXTRA_FILE_DEVICE_ID = "extra_file_device_id"
        const val EXTRA_FILE_TRANSFER_ID = "extra_file_transfer_id"
        const val EXTRA_FILE_ACCEPTED = "extra_file_accepted"
        const val ANDROID_EXTRA_IS_SENSITIVE = "android.content.extra.IS_SENSITIVE"
        private const val PREFS_NAME = "prismlink_android_host_prefs"
        private const val CLIPBOARD_SUPPRESS_TTL_MS = 2_500L

        private data class SuppressedClip(
            val sha256Hex: String,
            val expiresAtMs: Long,
        )

        private val suppressedClip = AtomicReference<SuppressedClip?>(null)

        @Volatile
        private var instance: PrismLinkPeerService? = null

        @Volatile
        private var pendingTeardownLatch: CountDownLatch? = null

        private val serviceRunningFlag = AtomicBoolean(false)

        @Volatile
        var activeDaemon: PrismLinkPeerDaemon? = null
            private set

        @Volatile
        private var latestSnapshot: AndroidHostServiceSnapshot = AndroidHostServiceSnapshot()

        private val snapshotListeners = CopyOnWriteArrayList<(AndroidHostServiceSnapshot) -> Unit>()

        private fun sha256Hex(text: String): String {
            val digest = MessageDigest.getInstance("SHA-256").digest(text.toByteArray(Charsets.UTF_8))
            return digest.joinToString("") { "%02x".format(it) }
        }

        /**
         * Register a content-hash anti-loop suppression entry before programmatically writing
         * to Android's clipboard (e.g. PIN/URI copy, clipboard history write-back, or remote paste).
         */
        fun suppressNextClipboardHash(text: String) {
            if (text.isEmpty()) return
            suppressedClip.set(
                SuppressedClip(
                    sha256Hex = sha256Hex(text),
                    expiresAtMs = SystemClock.elapsedRealtime() + CLIPBOARD_SUPPRESS_TTL_MS,
                ),
            )
        }

        private fun clearSyncedClipboardCache(context: Context) {
            runCatching {
                File(context.cacheDir, "sync_clipboard").listFiles()?.forEach { it.delete() }
            }
        }

        @Synchronized
        internal fun writeClipboard(text: String?, png: ByteArray?): Boolean = runCatching {
            val service = instance ?: return false
            if (service.destroyed.get() || !loadPrefs(service).collaborationEnabled) return false
            val clip: ClipData = if (text != null) {
                suppressNextClipboardHash(text)
                ClipData.newPlainText("PrismLink", text)
            } else {
                val dir = File(service.cacheDir, "sync_clipboard")
                check(dir.isDirectory || dir.mkdir())
                val target = File(dir, "${UUID.randomUUID()}.png")
                target.writeBytes(checkNotNull(png))
                val uri = FileProvider.getUriForFile(service, "${service.packageName}.clipboard", target)
                dir.listFiles()?.filterNot { it == target }?.forEach { it.delete() }
                ClipData.newUri(service.contentResolver, "PrismLink", uri)
            }
            if (Looper.myLooper() == Looper.getMainLooper()) {
                val cm = service.getSystemService(ClipboardManager::class.java)
                cm.setPrimaryClip(clip)
                true
            } else {
                val latch = CountDownLatch(1)
                val ok = AtomicBoolean(false)
                val posted = service.mainHandler.post {
                    try {
                        if (!service.destroyed.get()) {
                            val cm = service.getSystemService(ClipboardManager::class.java)
                            cm.setPrimaryClip(clip)
                            ok.set(true)
                        }
                    } catch (_: Throwable) {
                        ok.set(false)
                    } finally {
                        latch.countDown()
                    }
                }
                posted && latch.await(2, TimeUnit.SECONDS) && ok.get()
            }
        }.getOrDefault(false)

        internal fun isSuppressedClipboardText(text: String): Boolean {
            val cur = suppressedClip.get() ?: return false
            val now = SystemClock.elapsedRealtime()
            if (now > cur.expiresAtMs) {
                suppressedClip.compareAndSet(cur, null)
                return false
            }
            if (cur.sha256Hex == sha256Hex(text)) {
                suppressedClip.compareAndSet(cur, null)
                return true
            }
            return false
        }

        fun currentSnapshot(): AndroidHostServiceSnapshot = latestSnapshot.copy(
            privilegeStatus = PrivilegeManager.status(),
        )

        fun addSnapshotListener(listener: (AndroidHostServiceSnapshot) -> Unit) {
            val wasEmpty = snapshotListeners.isEmpty()
            snapshotListeners.add(listener)
            listener(currentSnapshot())
            if (wasEmpty) {
                refreshSnapshot()
            }
        }

        fun removeSnapshotListener(listener: (AndroidHostServiceSnapshot) -> Unit) {
            snapshotListeners.remove(listener)
        }

        fun loadPrefs(context: Context): AndroidHostRuntimePrefs {
            val sp = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            return AndroidHostRuntimePrefs(
                hostEnabled = sp.getBoolean("host_enabled", false),
                independentVirtualDisplay = sp.getBoolean("independent_virtual_display", false),
                turnOffPhysicalScreen = sp.getBoolean("turn_off_physical_screen", false),
                enableAudioCapture = sp.getBoolean("enable_audio_capture", true),
                collaborationEnabled = sp.getBoolean("collaboration_enabled", true),
                localDeviceName = sp.getString("local_device_name", "") ?: "",
                maxResolutionEdge = sp.getInt("max_resolution_edge", 1920),
                maxFps = sp.getInt("max_fps", 60),
                preferredCodec = sp.getString("preferred_codec", "auto") ?: "auto",
            )
        }

        fun savePrefs(context: Context, prefs: AndroidHostRuntimePrefs) {
            context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putBoolean("host_enabled", prefs.hostEnabled)
                .putBoolean("independent_virtual_display", prefs.independentVirtualDisplay)
                .putBoolean("turn_off_physical_screen", prefs.turnOffPhysicalScreen)
                .putBoolean("enable_audio_capture", prefs.enableAudioCapture)
                .putInt("max_resolution_edge", prefs.maxResolutionEdge)
                .putInt("max_fps", prefs.maxFps)
                .putString("preferred_codec", prefs.preferredCodec)
                .remove("allow_paired_unattended")
                .apply()
        }

        fun applyLiveScreenOff(context: Context, off: Boolean): Boolean {
            val next = loadPrefs(context).copy(turnOffPhysicalScreen = off)
            savePrefs(context, next)
            val svc = instance ?: return false
            val pipeline = synchronized(svc.lifecycleLock) { svc.activeHostPipeline } ?: return false
            return pipeline.setPhysicalScreenOff(off)
        }

        fun applyLiveAudioCapture(context: Context, enabled: Boolean): Boolean {
            val next = loadPrefs(context).copy(enableAudioCapture = enabled)
            savePrefs(context, next)
            val svc = instance ?: return false
            val pipeline = synchronized(svc.lifecycleLock) { svc.activeHostPipeline } ?: return false
            val (ok, _) = pipeline.setAudioCaptureEnabled(enabled)
            svc.postToScheduler { svc.publishServiceSnapshot() }
            return ok || !enabled
        }

        fun startAndSyncHost(context: Context, enableHost: Boolean) {
            savePrefs(context, loadPrefs(context).copy(hostEnabled = enableHost))
            syncService(context)
        }

        fun setCollaboration(context: Context, enabled: Boolean) {
            context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit().putBoolean("collaboration_enabled", enabled).apply()
            if (!enabled) clearSyncedClipboardCache(context.applicationContext)
            syncService(context)
        }

        fun setLocalDeviceName(context: Context, name: String, done: (Boolean) -> Unit = {}) {
            val clean = name.trim().filterNot { it.isISOControl() }.take(64)
            if (clean.isEmpty()) return done(false)
            context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit().putString("local_device_name", clean).apply()
            val svc = instance
            if (svc == null) {
                done(true)
                return
            }
            val scheduled = svc.postToScheduler {
                val ok = runCatching { activeDaemon?.setLocalDeviceName(clean) }.isSuccess
                svc.publishServiceSnapshot()
                svc.mainHandler.post { done(ok) }
            }
            if (!scheduled) svc.mainHandler.post { done(false) }
        }

        fun renamePeer(deviceId: String, alias: String?, done: (Boolean) -> Unit = {}) {
            val svc = instance ?: return done(false)
            val scheduled = svc.postToScheduler {
                val ok = runCatching {
                    activeDaemon?.renamePeer(deviceId, alias?.trim()?.ifEmpty { null })
                }.isSuccess
                svc.publishServiceSnapshot()
                svc.mainHandler.post { done(ok) }
            }
            if (!scheduled) svc.mainHandler.post { done(false) }
        }

        fun reconnectAllPeers() {
            val svc = instance ?: return
            svc.postToScheduler {
                runCatching { activeDaemon?.reconnectAll() }
                svc.publishServiceSnapshot()
            }
        }

        fun syncService(context: Context) {
            val prefs = loadPrefs(context)
            val intent = Intent(context.applicationContext, PrismLinkPeerService::class.java)
                .setAction(ACTION_SYNC_HOST_STATE)
            if (prefs.hostEnabled || prefs.collaborationEnabled) {
                ContextCompat.startForegroundService(context.applicationContext, intent)
            } else {
                context.applicationContext.stopService(intent)
            }
        }

        internal fun enqueuePost(send: (PrismLinkPeerDaemon) -> Unit) {
            val svc = instance ?: return
            svc.postToScheduler {
                if (latestSnapshot.canSend("notifications.send.post")) {
                    activeDaemon?.let { runCatching { send(it) } }
                }
            }
        }

        fun syncClipboardFromForeground(context: Context) {
            val svc = instance ?: return
            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
            svc.pushPrimaryClipIfAllowed(cm)
        }

        fun refreshSnapshot() {
            val svc = instance ?: return
            svc.postToScheduler { svc.publishServiceSnapshot() }
        }

        fun selectLockscreenTarget(target: Pair<String, String>?) {
            instance?.lockscreen?.select(target)
            refreshSnapshot()
        }

        fun refreshPairingPin() {
            val svc = instance ?: return
            svc.postToScheduler {
                svc.refreshPinInternal()
                svc.publishServiceSnapshot()
            }
        }

        fun decidePendingApproval(requestId: String, approve: Boolean, viewOnly: Boolean = false, done: (Boolean) -> Unit) {
            val svc = instance ?: return done(false)
            val scheduled = svc.postToScheduler {
                val success = runCatching {
                    if (viewOnly) svc.activeHostServer?.decidePendingApprovalViewOnly(requestId)
                    else svc.activeHostServer?.decidePendingApproval(requestId, approve)
                }.getOrNull() == true
                svc.publishServiceSnapshot()
                svc.mainHandler.post { done(success) }
            }
            if (!scheduled) svc.mainHandler.post { done(false) }
        }

        // The user is removing a pairing, not merely closing an individual permission.
        fun revokeAuthorizedClient(clientId: String, done: (Boolean) -> Unit) {
            val svc = instance ?: return done(false)
            val scheduled = svc.postToScheduler {
                val host = svc.activeHostServer
                val daemon = activeDaemon
                val hostOk = runCatching {
                    if (host?.listAuthorizedClients()?.any { it.clientId == clientId } == true) {
                        host.revokeAuthorizedClient(clientId)
                    } else true
                }.getOrDefault(false)
                val peerOk = runCatching {
                    if (daemon?.listPairedDevices()?.any { !it.revoked && it.deviceId == clientId } == true) {
                        daemon.revokePeer(clientId)
                    }
                    daemon != null
                }.getOrDefault(false)
                svc.publishServiceSnapshot()
                svc.mainHandler.post { done(hostOk && peerOk) }
            }
            if (!scheduled) svc.mainHandler.post { done(false) }
        }

        fun disconnectAllRemoteSessions() {
            val svc = instance ?: return
            svc.postToScheduler {
                runCatching { svc.activeHostServer?.disconnectAllSessions() }
                svc.publishServiceSnapshot()
            }
        }

        internal fun openRemoteNotificationDeepLink(
            notifKey: String,
            packageName: String,
            preferVirtualDisplay: Boolean,
        ) {
            val svc = instance ?: return
            if (svc.destroyed.get()) return
            val targetDisplayId = if (preferVirtualDisplay) {
                runCatching { svc.activeHostServer?.status()?.activeDisplayId?.toInt() ?: 0 }.getOrDefault(0)
            } else {
                0
            }
            svc.mainHandler.post {
                if (svc.destroyed.get()) return@post
                // Only launch active notifications via their verified PendingIntent; do not blindly
                // cold-launch arbitrary packages after a notification has already been dismissed.
                PrismLinkNotificationListener.instance
                    ?.launchNotificationOnVirtualDisplay(notifKey, targetDisplayId)
            }
        }

        fun resolveLanIpv4(): String {
            runCatching {
                val ifaces = NetworkInterface.getNetworkInterfaces() ?: return ""
                val candidates = mutableListOf<Pair<Int, String>>()
                while (ifaces.hasMoreElements()) {
                    val nif = ifaces.nextElement()
                    if (!nif.isUp || nif.isLoopback) continue
                    val name = nif.name.orEmpty().lowercase()
                    val isTunnelOrCell = name.startsWith("tun") ||
                        name.startsWith("tap") ||
                        name.startsWith("wg") ||
                        name.startsWith("rmnet") ||
                        name.startsWith("ccmni") ||
                        name.startsWith("pdp") ||
                        name.startsWith("dummy")
                    val isWifiOrEth = name.startsWith("wlan") ||
                        name.startsWith("wifi") ||
                        name.startsWith("eth") ||
                        name.startsWith("en")
                    val addrs = nif.inetAddresses
                    while (addrs.hasMoreElements()) {
                        val a = addrs.nextElement()
                        if (a is Inet4Address && !a.isLoopbackAddress && !a.isLinkLocalAddress) {
                            val ip = a.hostAddress.orEmpty()
                            if (ip.isEmpty()) continue
                            val bytes = a.address
                            val b0 = bytes[0].toInt() and 0xff
                            val b1 = bytes[1].toInt() and 0xff
                            val ipTier = when {
                                b0 == 192 && b1 == 168 -> 0
                                b0 == 10 -> 1
                                b0 == 172 && b1 in 16..31 -> 2
                                b0 == 100 && b1 in 64..127 -> 3
                                else -> 4
                            }
                            val ifaceTier = when {
                                isWifiOrEth && !isTunnelOrCell -> 0
                                !isTunnelOrCell -> 10
                                else -> 20
                            }
                            candidates.add((ifaceTier + ipTier) to ip)
                        }
                    }
                }
                return candidates.minByOrNull { it.first }?.second.orEmpty()
            }
            return ""
        }

        /**
         * Mandatory Android password-manager / OTP sensitive clipboard filter (RFC Decision 2/5).
         * Checks `ClipDescription.EXTRA_IS_SENSITIVE` (boolean `true` or integer `1`).
         */
        fun isSensitiveClipDescription(description: ClipDescription?): Boolean {
            val extras: PersistableBundle = description?.extras ?: return false
            return isSensitiveClipExtras(
                booleanFlag = extras.getBoolean(ANDROID_EXTRA_IS_SENSITIVE, false),
                intFlag = extras.getInt(ANDROID_EXTRA_IS_SENSITIVE, 0),
                stringFlag = extras.getString(ANDROID_EXTRA_IS_SENSITIVE),
            )
        }

        internal fun isSensitiveClipExtras(
            booleanFlag: Boolean,
            intFlag: Int,
            stringFlag: String?,
        ): Boolean {
            if (booleanFlag || intFlag != 0) return true
            val normalized = stringFlag?.trim()?.lowercase() ?: return false
            return normalized == "true" || normalized == "1"
        }
    }
}
