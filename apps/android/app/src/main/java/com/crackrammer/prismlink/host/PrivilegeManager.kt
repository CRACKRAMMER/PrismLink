package com.crackrammer.prismlink.host

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.SystemClock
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
import java.util.concurrent.atomic.AtomicReference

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
) {
    val rootActive: Boolean get() = active && tier == PrivilegeTier.TIER2_ROOT && uid == 0

    fun preferRoot(suDetected: Boolean): Boolean = suDetected && !active
}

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
    private const val SHIZUKU_PROVIDER_AUTHORITY = "moe.shizuku.privileged.api.shizuku"
    private const val PAIRING_TARGET_TTL_MS = 180_000L

    private val listeners = CopyOnWriteArrayList<(PrivilegeStatus) -> Unit>()
    private val activationLock = Any()
    private val binderLock = Any()

    @Volatile
    private var activeService: IPrismLinkPrivileged? = null
    private var activeDeathRecipient: IBinder.DeathRecipient? = null

    private data class PendingPairingTarget(
        val host: String,
        val port: Int,
        val expiresAtMs: Long,
    )

    // In-memory trusted pairing target so mutable PendingIntent fillIn() extras can NEVER redirect
    // direct-reply pairing codes to an attacker-controlled host/port (Sec P1-3).
    private val pendingPairingTarget = AtomicReference<PendingPairingTarget?>(null)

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

    // Passive discovery only. Executing su, even for an id check, can open a consent dialog.
    internal fun findSuBinary(
        path: String? = System.getenv("PATH"),
        executable: (File) -> Boolean = { it.isFile && it.canExecute() },
    ): String? {
        val known = listOf("/system/bin", "/system/xbin", "/sbin", "/su/bin", "/data/adb/ksu/bin", "/data/adb/magisk")
        val systemDirs = path.orEmpty().split(File.pathSeparatorChar).filter { dir ->
            dir.startsWith("/") &&
                dir.substring(1).substringBefore('/') in setOf("system", "system_ext", "vendor", "product", "odm", "apex") &&
                ".." !in dir.split('/')
        }
        return (known + systemDirs).distinct().map { File(it, "su") }.firstOrNull(executable)?.path
    }

    fun isRootAvailable(): Boolean = findSuBinary() != null

    /**
     * Detect whether Shizuku / Sui service is running on-device (zero external Maven artifacts).
     */
    fun isShizukuRunning(context: Context): Boolean = ShizukuBridge.isAvailable(context)

    /**
     * Tier 1 (or Tier 2 if Shizuku runs as Root) activation via Shizuku / Sui Binder bridge.
     */
    fun activateViaShizuku(context: Context, timeoutMs: Long = 15_000): PrivilegeStatus = synchronized(activationLock) {
        if (currentStatus.active && activeBinder() != null &&
            (currentStatus.tier == PrivilegeTier.TIER1_SHIZUKU || currentStatus.rootActive)
        ) {
            return@synchronized currentStatus
        }
        val token = issueBinderToken()
        val apkPath = context.applicationInfo.sourceDir
        val pkg = context.packageName
        val cmd = buildSafeRootLaunchCmd(apkPath, pkg, token)
        if (cmd == null) {
            PrismLinkBinderProvider.clearExpectedToken()
            return@synchronized updateStatus(
                PrivilegeStatus(
                    active = false,
                    tier = PrivilegeTier.NONE,
                    uid = -1,
                    detail = "Shizuku launch aborted: unsafe APK path or package parameters",
                ),
            )
        }
        lastRequestedSourceTier = PrivilegeTier.TIER1_SHIZUKU
        val latch = CountDownLatch(1)
        pendingLatch = latch

        val launchRes = ShizukuBridge.launchShellCommand(context, cmd, timeoutMs)
        if (launchRes.isFailure || !latch.await(6_000L, TimeUnit.MILLISECONDS)) {
            PrismLinkBinderProvider.clearExpectedToken()
            pendingLatch = null
            if (currentStatus.active && activeBinder() != null) return@synchronized currentStatus
            return@synchronized updateStatus(
                PrivilegeStatus(
                    active = false,
                    tier = PrivilegeTier.NONE,
                    uid = -1,
                    detail = "Shizuku activation failed: ${launchRes.exceptionOrNull()?.message ?: "timeout"}",
                ),
            )
        }
        pendingLatch = null
        currentStatus
    }

    /**
     * Guided best-effort auto-activation: Root (if detected) -> Shizuku (if running) -> Wireless ADB.
     */
    fun autoActivateBestAvailable(context: Context): PrivilegeStatus {
        if (currentStatus.active && activeBinder() != null) return currentStatus
        if (isRootAvailable()) {
            val r = activateViaRoot(context)
            if (r.active) return r
        }
        if (isShizukuRunning(context)) {
            val s = activateViaShizuku(context)
            if (s.active) return s
        }
        return tryAutoReconnectWirelessAdb(context)
    }

    /**
     * Generate a true 256-bit (32-byte) cryptographically random single-use token for Binder registration.
     */
    fun issueBinderToken(ttlMs: Long = PrismLinkBinderProvider.TOKEN_TTL_MS): String {
        val bytes = ByteArray(32)
        SecureRandom().nextBytes(bytes)
        val hex = bytes.joinToString("") { "%02x".format(it) }
        PrismLinkBinderProvider.armExpectedToken(hex, ttlMs = ttlMs)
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
        return "trap '' HUP; CLASSPATH='$apkPath' nohup app_process /system/bin " +
            "com.crackrammer.prismlink.daemon.PrivilegedMain " +
            "--package '$pkg' --token '$token' </dev/null >/dev/null 2>&1 &"
    }

    /**
     * Tier 2 Root / KernelSU activation: launches the exact same `:privileged-daemon` DEX
     * under UID 0 via `su`, reusing Binder `Surface` zero-copy and unlocking `FLAG_SECURE` + `/dev/uinput`.
     */
    fun activateViaRoot(context: Context, timeoutMs: Long = 12_000): PrivilegeStatus = synchronized(activationLock) {
        if (currentStatus.rootActive && activeBinder() != null) return@synchronized currentStatus
        val deadline = SystemClock.elapsedRealtime() + timeoutMs.coerceIn(1L, PrismLinkBinderProvider.TOKEN_TTL_MS)
        fun remainingMs() = (deadline - SystemClock.elapsedRealtime()).coerceAtLeast(0L)
        val suBin = findSuBinary() ?: "su"
        val token = issueBinderToken()
        val apkPath = context.applicationInfo.sourceDir
        val pkg = context.packageName
        val cmd = buildSafeRootLaunchCmd(apkPath, pkg, token)
        if (cmd == null) {
            PrismLinkBinderProvider.clearExpectedToken()
            return@synchronized updateStatus(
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
            Thread({
                runCatching { proc.inputStream.use { it.readBytes() } }
            }, "prismlink-su-drain").apply {
                isDaemon = true
                start()
            }
            val exited = proc.waitFor(remainingMs(), TimeUnit.MILLISECONDS)
            if (!exited) proc.destroy()
            exited && proc.exitValue() == 0
        }.getOrDefault(false)

        if (!launched || !latch.await(remainingMs(), TimeUnit.MILLISECONDS)) {
            PrismLinkBinderProvider.clearExpectedToken()
            pendingLatch = null
            // A failed switch must not invalidate a previously active wireless backend.
            if (currentStatus.active && activeBinder() != null) return@synchronized currentStatus
            return@synchronized updateStatus(
                PrivilegeStatus(
                    active = false,
                    tier = PrivilegeTier.NONE,
                    uid = -1,
                    detail = "Root/KernelSU activation timed out or permission denied",
                ),
            )
        }
        pendingLatch = null
        currentStatus
    }

    /**
     * Tier 1 Wireless ADB self-activation (strictly local device IP + valid port 1..65535) via pure-Rust UniFFI.
     */
    fun activateViaWirelessAdb(
        context: Context,
        host: String,
        connectPort: Int,
        timeoutMs: Long = 6_000,
    ): PrivilegeStatus = synchronized(activationLock) {
        val localIps = collectLocalDeviceIps()
        if (!isLocalDeviceHost(host, localIps) || connectPort !in 1..65535) {
            return@synchronized updateStatus(
                PrivilegeStatus(
                    active = false,
                    tier = PrivilegeTier.NONE,
                    uid = -1,
                    detail = "Wireless ADB activation rejected: non-local host or invalid port",
                ),
            )
        }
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
            pendingLatch = null
            // Preserve a previously active privileged daemon if a retry/reconnect fails.
            if (currentStatus.active && activeBinder() != null) return@synchronized currentStatus
            return@synchronized updateStatus(
                PrivilegeStatus(
                    active = false,
                    tier = PrivilegeTier.NONE,
                    uid = -1,
                    detail = "Wireless ADB activation failed: ${res.exceptionOrNull()?.message ?: "timeout"}",
                ),
            )
        }
        pendingLatch = null
        currentStatus
    }

    /**
     * Discover all on-device `_adb-tls-connect._tcp` candidates (strictly filtered to local device IPs
     * with a scoped `MulticastLock`) and try each candidate so forged LAN mDNS records cannot DoS auto-reconnect.
     */
    fun tryAutoReconnectWirelessAdb(context: Context): PrivilegeStatus {
        val candidates = discoverLocalAdbServices(context, isPairing = false)
        for ((host, port) in candidates) {
            val st = activateViaWirelessAdb(context, host, port)
            if (st.active) {
                return st
            }
        }
        return currentStatus
    }

    /**
     * Discover deduplicated on-device `_adb-tls-pairing._tcp` (`isPairing = true`) or
     * `_adb-tls-connect._tcp` (`isPairing = false`) endpoints strictly matching loopback / local IPs.
     */
    fun discoverLocalAdbServices(
        context: Context,
        isPairing: Boolean,
        timeoutMs: Long = 2_000L,
    ): List<Pair<String, Int>> {
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        val mlock = runCatching {
            wifi?.createMulticastLock("prismlink-adb-mdns")?.apply {
                setReferenceCounted(false)
                acquire()
            }
        }.getOrNull()
        try {
            val localIps = collectLocalDeviceIps()
            val services = runCatching { adbDiscoverWirelessServices(timeoutMs.toULong()) }.getOrDefault(emptyList())
            val out = LinkedHashSet<Pair<String, Int>>()
            for (svc in services) {
                if (svc.isPairing != isPairing) continue
                for (addr in svc.addrs) {
                    val (host, port) = parseHostPort(addr) ?: continue
                    if (port in 1..65535 && isLocalDeviceHost(host, localIps)) {
                        out.add(host to port)
                    }
                }
            }
            return out.toList()
        } finally {
            runCatching {
                if (mlock?.isHeld == true) {
                    mlock.release()
                }
            }
        }
    }

    fun discoverLocalAdbService(
        context: Context,
        isPairing: Boolean,
        timeoutMs: Long = 2_000L,
    ): Pair<String, Int>? = discoverLocalAdbServices(context, isPairing, timeoutMs).firstOrNull()

    private fun canonicalizeIp(host: String): String {
        val stripped = host.trim().removePrefix("[").removeSuffix("]").substringBefore('%').lowercase()
        if (stripped == "localhost") return "127.0.0.1"
        return runCatching { InetAddress.getByName(stripped).hostAddress?.lowercase() ?: stripped }
            .getOrDefault(stripped)
    }

    internal fun isLocalDeviceHost(host: String, localIps: Set<String>): Boolean {
        val raw = host.trim().removePrefix("[").removeSuffix("]").substringBefore('%').lowercase()
        if (raw == "127.0.0.1" || raw == "::1" || raw == "localhost") {
            return true
        }
        if (raw in localIps) {
            return true
        }
        val canon = canonicalizeIp(raw)
        return canon == "127.0.0.1" || canon == "::1" || canon == "0:0:0:0:0:0:0:1" || canon in localIps
    }

    private fun collectLocalDeviceIps(): Set<String> {
        val out = mutableSetOf("127.0.0.1", "::1", "0:0:0:0:0:0:0:1")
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
     * Pair with on-device Wireless Debugging (strictly validating local device host & port 1..65535).
     */
    fun completeWirelessAdbPairing(
        context: Context,
        host: String,
        pairingPort: Int,
        pairingCode: String,
    ): Result<String> {
        val localIps = collectLocalDeviceIps()
        if (!isLocalDeviceHost(host, localIps) || pairingPort !in 1..65535) {
            return Result.failure(IllegalArgumentException("Refused non-local ADB pairing host or invalid port"))
        }
        val trimmedCode = pairingCode.trim()
        if (trimmedCode.length != 6 || !trimmedCode.all(Char::isDigit)) {
            return Result.failure(IllegalArgumentException("Pairing code must be 6 digits"))
        }
        return runCatching {
            val outcome = adbPairWirelessDevice(
                storageDir = context.filesDir.absolutePath,
                host = host,
                port = pairingPort.toUShort(),
                pairingCode = trimmedCode,
                keyLabel = "prismlink@${Build.MODEL}",
            )
            outcome.peerDeviceGuid
        }
    }

    internal fun consumePendingPairingTarget(): Pair<String, Int>? {
        val target = pendingPairingTarget.getAndSet(null) ?: return null
        if (SystemClock.elapsedRealtime() > target.expiresAtMs) {
            return null
        }
        return target.host to target.port
    }

    /**
     * Post a direct-reply notification allowing the user to enter the 6-digit Wireless Debugging
     * pairing code without leaving Android's Developer Options screen.
     *
     * Returns `true` if posted, `false` if `POST_NOTIFICATIONS` permission is not granted or target invalid.
     */
    fun showWirelessAdbPairingNotification(context: Context, host: String, pairingPort: Int): Boolean {
        val localIps = collectLocalDeviceIps()
        if (!isLocalDeviceHost(host, localIps) || pairingPort !in 1..65535) {
            return false
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return false
        }
        val zh = isZhLocale(context)
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return false
        val channel = NotificationChannel(
            PAIRING_NOTIFICATION_CHANNEL,
            if (zh) "无线 ADB 配对" else "Wireless ADB Pairing",
            NotificationManager.IMPORTANCE_HIGH,
        )
        nm.createNotificationChannel(channel)

        // Store trusted (host, port) in-memory instead of Intent extras so a mutable PendingIntent
        // fill-in Intent from a third-party NotificationListener cannot redirect pairing traffic.
        pendingPairingTarget.set(
            PendingPairingTarget(
                host = host,
                port = pairingPort,
                expiresAtMs = SystemClock.elapsedRealtime() + PAIRING_TARGET_TTL_MS,
            ),
        )

        val remoteInput = RemoteInput.Builder(KEY_PAIRING_CODE_REPLY)
            .setLabel(if (zh) "输入 6 位无线调试配对码" else "Enter 6-digit Wireless Debugging pairing code")
            .build()
        val replyIntent = Intent(context, AdbPairingReplyReceiver::class.java)
        val pendingIntent = PendingIntent.getBroadcast(
            context,
            PAIRING_NOTIFICATION_ID,
            replyIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE,
        )
        val action = NotificationCompat.Action.Builder(
            android.R.drawable.ic_menu_send,
            if (zh) "输入配对码" else "Enter Pairing Code",
            pendingIntent,
        ).addRemoteInput(remoteInput).build()

        val notification = NotificationCompat.Builder(context, PAIRING_NOTIFICATION_CHANNEL)
            .setSmallIcon(com.crackrammer.prismlink.R.drawable.ic_stat_prismlink)
            .setContentTitle(if (zh) "PrismLink 无线调试配对就绪" else "PrismLink Wireless ADB Pairing Ready")
            .setContentText(
                if (zh) "已发现本机配对端口 $host:$pairingPort，点下方直接输入 6 位配对码"
                else "Found pairing service at $host:$pairingPort. Tap below to enter 6-digit code.",
            )
            .addAction(action)
            .setAutoCancel(true)
            .build()
        nm.notify(PAIRING_NOTIFICATION_ID, notification)
        return true
    }

    internal fun isZhLocale(context: Context): Boolean {
        val sp = context.applicationContext.getSharedPreferences("prismlink_ui_prefs", Context.MODE_PRIVATE)
        return when (sp.getString("lang", null)) {
            "ZhCn" -> true
            "En" -> false
            else -> java.util.Locale.getDefault().language == "zh"
        }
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
        val replacedSvc = synchronized(binderLock) {
            // Unlink prior daemon death recipient so a departing old daemon NEVER wipes the new active one.
            val prevSvc = activeService
            val prevDeath = activeDeathRecipient
            if (prevSvc != null && prevDeath != null) {
                runCatching { prevSvc.asBinder().unlinkToDeath(prevDeath, 0) }
            }
            val deathRecipient = IBinder.DeathRecipient {
                val cleared = synchronized(binderLock) {
                    if (activeService === service) {
                        activeService = null
                        activeDeathRecipient = null
                        true
                    } else {
                        false
                    }
                }
                if (cleared) {
                    updateStatus(
                        PrivilegeStatus(
                            active = false,
                            tier = PrivilegeTier.NONE,
                            uid = -1,
                            detail = "Privileged daemon disconnected",
                        ),
                    )
                }
            }
            activeService = service
            activeDeathRecipient = deathRecipient
            runCatching { service.asBinder().linkToDeath(deathRecipient, 0) }
            if (prevSvc != null && prevSvc !== service) prevSvc else null
        }
        // Shut down superseded daemon asynchronously so ADB -> Root upgrades never leave orphans.
        if (replacedSvc != null) {
            Thread({ runCatching { replacedSvc.shutdown() } }, "prismlink-prev-daemon-stop")
                .apply { isDaemon = true; start() }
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
        val svc = synchronized(binderLock) {
            val prev = activeService
            val prevDeath = activeDeathRecipient
            if (prev != null && prevDeath != null) {
                runCatching { prev.asBinder().unlinkToDeath(prevDeath, 0) }
            }
            activeService = null
            activeDeathRecipient = null
            prev
        }
        runCatching { svc?.shutdown() }
        updateStatus(
            PrivilegeStatus(
                active = false,
                tier = PrivilegeTier.NONE,
                uid = -1,
                detail = "Privileged daemon stopped",
            ),
        )
    }

    private fun updateStatus(status: PrivilegeStatus): PrivilegeStatus {
        currentStatus = status
        listeners.forEach { listener -> runCatching { listener(status) } }
        return status
    }

    private fun parseHostPort(raw: String): Pair<String, Int>? {
        val trimmed = raw.trim()
        val lastColon = trimmed.lastIndexOf(':')
        if (lastColon <= 0 || lastColon >= trimmed.length - 1) return null
        val host = trimmed.substring(0, lastColon).removePrefix("[").removeSuffix("]")
        val port = trimmed.substring(lastColon + 1).toIntOrNull() ?: return null
        return host to port
    }
}
