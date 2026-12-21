package com.crackrammer.prismlink.host

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.media.Ringtone
import android.media.RingtoneManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.Build
import android.os.IBinder
import android.os.PersistableBundle
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import uniffi.prismlink_client_ffi.PrismLinkPeerDaemon
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit

/**
 * Always-on low-power Android ForegroundService hosting the Rust `PrismLinkPeerDaemon`:
 * - Maintains persistent TLS 1.3 Control Plane & P0 collaboration plugins at zero GPU/encoder cost.
 * - Enforces mandatory `ClipDescription.EXTRA_IS_SENSITIVE` password-manager filtering.
 * - Publishes low-frequency battery/charging/network telemetry & executes Find-My-Device ringing.
 */
class PrismLinkPeerService : Service() {
    private var clipboardManager: ClipboardManager? = null
    private var scheduler: ScheduledExecutorService? = null
    @Volatile
    private var activeRingtone: Ringtone? = null
    @Volatile
    private var ringStopFuture: ScheduledFuture<*>? = null

    private val clipboardListener = ClipboardManager.OnPrimaryClipChangedListener {
        val cm = clipboardManager ?: return@OnPrimaryClipChangedListener
        val clip = runCatching { cm.primaryClip }.getOrNull() ?: return@OnPrimaryClipChangedListener
        if (clip.itemCount <= 0) return@OnPrimaryClipChangedListener
        // Check sensitivity BEFORE coerceToText() so password managers never get queried or copied into JVM heap
        val desc = clip.description ?: return@OnPrimaryClipChangedListener
        if (isSensitiveClipDescription(desc)) return@OnPrimaryClipChangedListener
        val text = clip.getItemAt(0).coerceToText(this)?.toString().orEmpty()
        if (text.isEmpty()) return@OnPrimaryClipChangedListener
        // Push over background executor to keep the Android main thread strictly ANR-free
        scheduler?.execute {
            runCatching { activeDaemon?.pushLocalClipboardText(text, false) }
        }
    }

    override fun onCreate() {
        super.onCreate()
        val fgsStarted = runCatching {
            val fgsType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
            } else {
                0
            }
            ServiceCompat.startForeground(
                this,
                SERVICE_NOTIFICATION_ID,
                buildForegroundNotification(),
                fgsType,
            )
            true
        }.getOrDefault(false)
        if (!fgsStarted) {
            stopSelf()
            return
        }

        val storageDir = filesDir.absolutePath
        val deviceName = Build.MODEL ?: "PrismLink Android"
        val exec = Executors.newSingleThreadScheduledExecutor()
        scheduler = exec
        exec.execute {
            val daemon = runCatching {
                PrismLinkPeerDaemon.start(
                    storageDir = storageDir,
                    deviceName = deviceName,
                    tcpPort = 48990u,
                )
            }.getOrNull()
            activeDaemon = daemon
        }
        exec.scheduleWithFixedDelay({ publishTelemetrySnapshot() }, 3, 30, TimeUnit.SECONDS)

        clipboardManager = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        clipboardManager?.addPrimaryClipChangedListener(clipboardListener)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_RING_DEVICE -> triggerFindDeviceRing()
            ACTION_STOP_RING -> stopFindDeviceRing()
        }
        return START_STICKY
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        stopFindDeviceRing()
        stopSelf(startId)
    }

    override fun onDestroy() {
        stopFindDeviceRing()
        clipboardManager?.removePrimaryClipChangedListener(clipboardListener)
        scheduler?.shutdownNow()
        scheduler = null
        runCatching { activeDaemon?.close() }
        activeDaemon = null
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun publishTelemetrySnapshot() {
        val daemon = activeDaemon ?: return
        val batteryStatus = registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val level = batteryStatus?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
        val scale = batteryStatus?.getIntExtra(BatteryManager.EXTRA_SCALE, 100) ?: 100
        val pct = if (level >= 0 && scale > 0) (level * 100) / scale else -1
        val status = batteryStatus?.getIntExtra(BatteryManager.EXTRA_STATUS, -1) ?: -1
        val charging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
            status == BatteryManager.BATTERY_STATUS_FULL

        val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        val caps = cm?.getNetworkCapabilities(cm.activeNetwork)
        val networkType = when {
            caps?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true -> "wifi"
            caps?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true -> "cellular"
            caps?.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) == true -> "ethernet"
            else -> "unknown"
        }
        val pctByte = if (pct in 0..100) pct.toUByte() else 255u.toUByte()
        val privStatus = PrivilegeManager.status()
        val tierWire = when (privStatus.tier) {
            PrivilegeTier.TIER2_ROOT -> "root"
            PrivilegeTier.TIER1_SHIZUKU -> "shizuku"
            PrivilegeTier.TIER1_WIRELESS_ADB -> "shell_adb"
            PrivilegeTier.NONE -> "none"
        }
        val km = getSystemService(Context.KEYGUARD_SERVICE) as? android.app.KeyguardManager
        val locked = km?.isDeviceLocked == true
        runCatching {
            daemon.updateLocalTelemetry(
                batteryPercent = pctByte,
                isCharging = charging,
                networkType = networkType,
                remoteHostReady = privStatus.active,
                androidHostTier = tierWire,
                screenLocked = locked,
            )
        }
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

    private fun buildForegroundNotification(): Notification {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val channel = NotificationChannel(
            SERVICE_CHANNEL_ID,
            "PrismLink Background Sync",
            NotificationManager.IMPORTANCE_LOW,
        )
        nm.createNotificationChannel(channel)
        return NotificationCompat.Builder(this, SERVICE_CHANNEL_ID)
            .setSmallIcon(android.R.drawable.stat_notify_sync)
            .setContentTitle("PrismLink Connected")
            .setContentText("Control plane active (clipboard, files, notifications, media)")
            .setOngoing(true)
            .build()
    }

    companion object {
        const val SERVICE_CHANNEL_ID = "prismlink_peer_daemon"
        const val SERVICE_NOTIFICATION_ID = 48990
        const val ACTION_RING_DEVICE = "com.crackrammer.prismlink.ACTION_RING_DEVICE"
        const val ACTION_STOP_RING = "com.crackrammer.prismlink.ACTION_STOP_RING"
        const val ANDROID_EXTRA_IS_SENSITIVE = "android.content.extra.IS_SENSITIVE"

        @Volatile
        var activeDaemon: PrismLinkPeerDaemon? = null
            private set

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
