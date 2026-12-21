package com.crackrammer.prismlink.host

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.RemoteInput
import androidx.core.content.ContextCompat
import com.crackrammer.prismlink.daemon.IPrismLinkPrivileged
import com.crackrammer.prismlink.daemon.PrismLinkPrivilegedService
import uniffi.prismlink_client_ffi.adbActivatePrivilegedDaemon
import uniffi.prismlink_client_ffi.adbDiscoverWirelessServices
import uniffi.prismlink_client_ffi.adbPairWirelessDevice
import java.io.File
import java.net.InetAddress
import java.net.NetworkInterface
import java.security.SecureRandom
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * Strictly privileged Android Host tier model (Tier 1 Shell/ADB/Shizuku & Tier 2 Root/KernelSU only).
 */
enum class PrivilegeTier(val rustWireName: String) {
    NONE("none"),
    TIER1_WIRELESS_ADB("tier1_shell_adb"),
    TIER1_SHIZUKU("tier1_shizuku"),
    TIER2_ROOT("tier2_root"),
}

data class PrivilegeStatus(
    val active: Boolean,
    val tier: PrivilegeTier,
    val uid: Int,
    val detail: String,
)

/**
 * Unified Android Host privilege orchestrator supporting:
 * 1. Tier 2 Root / KernelSU (`su -c`, UID 0) — reuses identical `:privileged-daemon` Binder IPC.
 * 2. Tier 1 Shizuku (`moe.shizuku.privileged.api.shizuku` Binder detection, UID 2000).
 * 3. Tier 1 Built-in Wireless ADB self-activation (`prismlink-adb-wireless` via UniFFI).
 */
object PrivilegeManager {
    const val PAIRING_NOTIFICATION_CHANNEL = "prismlink_wireless_adb_pairing"
    const val PAIRING_NOTIFICATION_ID = 48991
    const val KEY_PAIRING_CODE_REPLY = "adb_pairing_code"
    const val EXTRA_PAIRING_HOST = "adb_pairing_host"
    const val EXTRA_PAIRING_PORT = "adb_pairing_port"
    private const val SHIZUKU_PROVIDER_AUTHORITY = "moe.shizuku.privileged.api.shizuku"

    private val listeners = CopyOnWriteArrayList<(PrivilegeStatus) -> Unit>()

    @Volatile
    private var activeService: IPrismLinkPrivileged? = null

    @Volatile
    private var currentStatus: PrivilegeStatus = PrivilegeStatus(
        active = false,
        tier = PrivilegeTier.NONE,
        uid = -1,
        detail = "Privileged host inactive (requires Wireless ADB, Shizuku, or Root)",
    )

    @Volatile
    private var pendingLatch: CountDownLatch? = null

    @Volatile
    private var lastRequestedSourceTier: PrivilegeTier = PrivilegeTier.TIER1_WIRELESS_ADB

    fun status(): PrivilegeStatus = currentStatus

    fun activeBinder(): IPrismLinkPrivileged? {
        val svc = activeService
        if (svc != null && svc.asBinder().isBinderAlive) {
            return svc
        }
        return null
    }

    fun addStatusListener(listener: (PrivilegeStatus) -> Unit) {
        listeners.add(listener)
        listener(currentStatus)
    }

    fun removeStatusListener(listener: (PrivilegeStatus) -> Unit) {
        listeners.remove(listener)
    }

    /**
     * Select best available privileged activation tier without ever falling back to unprivileged APIs.
     */
    fun selectPreferredTier(
        rootAvailable: Boolean,
        shizukuRunning: Boolean,
        wirelessAdbReady: Boolean,
    ): PrivilegeTier = when {
        rootAvailable -> PrivilegeTier.TIER2_ROOT
        shizukuRunning -> PrivilegeTier.TIER1_SHIZUKU
        wirelessAdbReady -> PrivilegeTier.TIER1_WIRELESS_ADB
        else -> PrivilegeTier.NONE
    }

    fun findSuBinary(): String? {
        val suPaths = listOf(
            "/system/bin/su",
            "/system/xbin/su",
            "/sbin/su",
            "/su/bin/su",
            "/data/adb/ksu/bin/su",
            "/data/adb/magisk/su",
        )
        return suPaths.firstOrNull { File(it).canExecute() }
    }

    fun isRootAvailable(): Boolean = findSuBinary() != null

    /**
     * Detect whether Shizuku service is running on-device without needing external Maven artifacts.
     */
    fun isShizukuRunning(context: Context): Boolean {
        return runCatching {
            val uri = Uri.parse("content://$SHIZUKU_PROVIDER_AUTHORITY")
            val reply: Bundle? = context.contentResolver.call(uri, "getBinder", null, null)
            val binder: IBinder? = reply?.getBinder("moe.shizuku.privileged.api.intent.extra.BINDER")
            binder != null && binder.pingBinder()
        }.getOrDefault(false)
    }

    /**
     * Generate a true 256-bit (32-byte) cryptographically random single-use token for Binder registration.
     */
    fun issueBinderToken(): String {
        val bytes = ByteArray(32)
        SecureRandom().nextBytes(bytes)
        val hex = bytes.joinToString("") { "%02x".format(it) }
        PrismLinkBinderProvider.armExpectedToken(hex)
        return hex
    }

    internal fun buildSafeRootLaunchCmd(apkPath: String, pkg: String, token: String): String? {
        // Android 11–16 APK paths use `/data/app/~~<rand>==/<pkg>-<rand>==/base.apk` (single-quoted below)
        val safeApkRegex = Regex("^/[A-Za-z0-9._/\\-=+,@~]+$")
        val safePkgRegex = Regex("^[A-Za-z0-9._]{3,128}$")
        val safeTokenRegex = Regex("^[0-9a-fA-F]{32,128}$")
        if (!safeApkRegex.matches(apkPath) || apkPath.contains("..")) return null
        if (!safePkgRegex.matches(pkg)) return null
        if (!safeTokenRegex.matches(token)) return null
        return "CLASSPATH='$apkPath' nohup app_process /system/bin " +
            "com.crackrammer.prismlink.daemon.PrivilegedMain " +
            "--package '$pkg' --token '$token' >/dev/null 2>&1 &"
    }

    /**
     * Tier 2 Root / KernelSU activation: launches the exact same `:privileged-daemon` DEX
     * under UID 0 via `su`, reusing Binder `Surface` zero-copy and unlocking `FLAG_SECURE` + `/dev/uinput`.
     */
    fun activateViaRoot(context: Context, timeoutMs: Long = 5_000): PrivilegeStatus {
        val suBin = findSuBinary() ?: "su"
        val token = issueBinderToken()
        val apkPath = context.applicationInfo.sourceDir
        val pkg = context.packageName
        val cmd = buildSafeRootLaunchCmd(apkPath, pkg, token)
        if (cmd == null) {
            PrismLinkBinderProvider.clearExpectedToken()
            return updateStatus(
                PrivilegeStatus(
                    active = false,
                    tier = PrivilegeTier.NONE,
                    uid = -1,
                    detail = "Root launch aborted: unsafe APK path or package parameters",
                ),
            )
        }
        lastRequestedSourceTier = PrivilegeTier.TIER2_ROOT
        val latch = CountDownLatch(1)
        pendingLatch = latch

        val launched = runCatching {
            val proc = ProcessBuilder(suBin, "-c", cmd)
                .redirectErrorStream(true)
                .start()
            // Drain combined stdout/stderr on a daemon thread to prevent pipe buffer stalls
            Thread({
                runCatching { proc.inputStream.use { it.readBytes() } }
            }, "prismlink-su-drain").apply {
                isDaemon = true
                start()
            }
            val exited = proc.waitFor(timeoutMs, TimeUnit.MILLISECONDS)
            exited && proc.exitValue() == 0
        }.getOrDefault(false)

        if (!launched || !latch.await(timeoutMs, TimeUnit.MILLISECONDS)) {
            PrismLinkBinderProvider.clearExpectedToken()
            return updateStatus(
                PrivilegeStatus(
                    active = false,
                    tier = PrivilegeTier.NONE,
                    uid = -1,
                    detail = "Root/KernelSU activation timed out or permission denied",
                ),
            )
        }
        return currentStatus
    }

    /**
     * Tier 1 Wireless ADB self-activation (loopback `_adb-tls-connect._tcp`) via pure-Rust UniFFI.
     */
    fun activateViaWirelessAdb(
        context: Context,
        host: String,
        connectPort: Int,
        timeoutMs: Long = 6_000,
    ): PrivilegeStatus {
        val token = issueBinderToken()
        val apkPath = context.applicationInfo.sourceDir
        val pkg = context.packageName
        lastRequestedSourceTier = PrivilegeTier.TIER1_WIRELESS_ADB
        val latch = CountDownLatch(1)
        pendingLatch = latch

        val res = runCatching {
            adbActivatePrivilegedDaemon(
                storageDir = context.filesDir.absolutePath,
                host = host,
                port = connectPort.toUShort(),
                apkPath = apkPath,
                packageName = pkg,
                binderToken = token,
            )
        }
        if (res.isFailure || !latch.await(timeoutMs, TimeUnit.MILLISECONDS)) {
            PrismLinkBinderProvider.clearExpectedToken()
            return updateStatus(
                PrivilegeStatus(
                    active = false,
                    tier = PrivilegeTier.NONE,
                    uid = -1,
                    detail = "Wireless ADB activation failed: ${res.exceptionOrNull()?.message ?: "timeout"}",
                ),
            )
        }
        return currentStatus
    }

    /**
     * Discover on-device `_adb-tls-connect._tcp` (strictly filtered to loopback or local device IPs
     * so we never activate or leak our binder token to another phone on the same Wi-Fi network)
     * and silently reconnect after reboot when Wireless Debugging is enabled.
     */
    fun tryAutoReconnectWirelessAdb(context: Context): PrivilegeStatus {
        val localIps = collectLocalDeviceIps()
        val services = runCatching { adbDiscoverWirelessServices(1_500uL) }.getOrDefault(emptyList())
        for (svc in services) {
            if (svc.isPairing) continue
            for (addr in svc.addrs) {
                val (host, port) = parseHostPort(addr) ?: continue
                if (isLocalDeviceHost(host, localIps)) {
                    return activateViaWirelessAdb(context, host, port)
                }
            }
        }
        return currentStatus
    }

    internal fun isLocalDeviceHost(host: String, localIps: Set<String>): Boolean {
        val normalized = host.substringBefore('%').lowercase()
        if (normalized == "127.0.0.1" || normalized == "::1" || normalized == "localhost") {
            return true
        }
        return normalized in localIps
    }

    private fun collectLocalDeviceIps(): Set<String> {
        val out = mutableSetOf("127.0.0.1", "::1")
        runCatching {
            val ifaces = NetworkInterface.getNetworkInterfaces() ?: return@runCatching
            while (ifaces.hasMoreElements()) {
                val nif = ifaces.nextElement()
                val addrs = nif.inetAddresses
                while (addrs.hasMoreElements()) {
                    val a: InetAddress = addrs.nextElement()
                    val ip = a.hostAddress?.substringBefore('%')?.lowercase()
                    if (!ip.isNullOrEmpty()) {
                        out.add(ip)
                    }
                }
            }
        }
        return out
    }

    /**
     * Pair with on-device Wireless Debugging using the 6-digit pairing code entered in the
     * notification direct-reply action.
     */
    fun completeWirelessAdbPairing(
        context: Context,
        host: String,
        pairingPort: Int,
        pairingCode: String,
    ): Result<String> {
        return runCatching {
            val outcome = adbPairWirelessDevice(
                storageDir = context.filesDir.absolutePath,
                host = host,
                port = pairingPort.toUShort(),
                pairingCode = pairingCode.trim(),
                keyLabel = "prismlink@${android.os.Build.MODEL}",
            )
            outcome.peerDeviceGuid
        }
    }

    /**
     * Post a direct-reply notification allowing the user to enter the 6-digit Wireless Debugging
     * pairing code without leaving Android's Developer Options screen.
     */
    fun showWirelessAdbPairingNotification(context: Context, host: String, pairingPort: Int) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        val channel = NotificationChannel(
            PAIRING_NOTIFICATION_CHANNEL,
            "Wireless ADB Pairing",
            NotificationManager.IMPORTANCE_HIGH,
        )
        nm.createNotificationChannel(channel)

        val remoteInput = RemoteInput.Builder(KEY_PAIRING_CODE_REPLY)
            .setLabel("Enter 6-digit Wireless Debugging pairing code")
            .build()
        val replyIntent = Intent(context, AdbPairingReplyReceiver::class.java).apply {
            putExtra(EXTRA_PAIRING_HOST, host)
            putExtra(EXTRA_PAIRING_PORT, pairingPort)
        }
        val pendingIntent = PendingIntent.getBroadcast(
            context,
            PAIRING_NOTIFICATION_ID,
            replyIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE,
        )
        val action = NotificationCompat.Action.Builder(
            android.R.drawable.ic_menu_send,
            "Enter Pairing Code",
            pendingIntent,
        ).addRemoteInput(remoteInput).build()

        val notification = NotificationCompat.Builder(context, PAIRING_NOTIFICATION_CHANNEL)
            .setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
            .setContentTitle("PrismLink Wireless ADB Pairing Ready")
            .setContentText("Found pairing service at $host:$pairingPort. Tap to enter 6-digit code.")
            .addAction(action)
            .setAutoCancel(true)
            .build()
        nm.notify(PAIRING_NOTIFICATION_ID, notification)
    }

    internal fun onPrivilegedBinderRegistered(service: IPrismLinkPrivileged, callingUid: Int) {
        val tierInt = PrismLinkPrivilegedService.classifyPrivilegeTier(callingUid)
        if (tierInt <= 0) return

        val resolvedTier = when (tierInt) {
            2 -> PrivilegeTier.TIER2_ROOT
            else -> if (lastRequestedSourceTier == PrivilegeTier.TIER1_SHIZUKU) {
                PrivilegeTier.TIER1_SHIZUKU
            } else {
                PrivilegeTier.TIER1_WIRELESS_ADB
            }
        }
        activeService = service
        runCatching {
            service.asBinder().linkToDeath(
                {
                    activeService = null
                    updateStatus(
                        PrivilegeStatus(
                            active = false,
                            tier = PrivilegeTier.NONE,
                            uid = -1,
                            detail = "Privileged daemon disconnected",
                        ),
                    )
                },
                0,
            )
        }
        updateStatus(
            PrivilegeStatus(
                active = true,
                tier = resolvedTier,
                uid = callingUid,
                detail = "Active (${resolvedTier.name}, uid=$callingUid)",
            ),
        )
        pendingLatch?.countDown()
    }

    fun shutdownDaemon() {
        runCatching { activeService?.shutdown() }
        activeService = null
        updateStatus(
            PrivilegeStatus(
                active = false,
                tier = PrivilegeTier.NONE,
                uid = -1,
                detail = "Privileged daemon stopped",
            ),
        )
    }

    private fun updateStatus(next: PrivilegeStatus): PrivilegeStatus {
        currentStatus = next
        listeners.forEach { runCatching { it(next) } }
        return next
    }

    internal fun parseHostPort(addr: String): Pair<String, Int>? {
        val idx = addr.lastIndexOf(':')
        if (idx <= 0 || idx >= addr.lastIndex) return null
        val host = addr.substring(0, idx).removePrefix("[").removeSuffix("]")
        val port = addr.substring(idx + 1).toIntOrNull() ?: return null
        return host to port
    }
}
