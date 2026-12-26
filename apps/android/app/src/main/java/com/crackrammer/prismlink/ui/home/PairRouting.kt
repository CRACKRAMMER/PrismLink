package com.crackrammer.prismlink.ui.home

import android.content.Context
import com.crackrammer.prismlink.AndroidClientSettings
import com.crackrammer.prismlink.ParsedPairUri
import com.crackrammer.prismlink.SavedHostItem
import com.crackrammer.prismlink.host.PrismLinkPeerService
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import uniffi.prismlink_client_ffi.AndroidConnectConfig
import uniffi.prismlink_client_ffi.AndroidDiscoveredHost
import uniffi.prismlink_client_ffi.AndroidPairedPeer

internal data class ConnectTargetSnapshot(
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
    val overrideBitrateMbps: Int? = null,
    val overrideOrientation: String? = null,
    val overrideTouchMode: String? = null,
    val overrideChroma444: Boolean? = null,
)

internal data class PinChallengeState(
    val target: ConnectTargetSnapshot,
    val hostName: String,
    val fingerprint: String,
    val unattendedPasswordAccepted: Boolean,
)

internal sealed interface PairUriRoute {
    data object Expired : PairUriRoute

    data class Collaboration(
        val candidates: List<String>,
        val pin: String?,
        val expectedDeviceId: String?,
    ) : PairUriRoute {
        val canAutoConnect: Boolean
            get() = candidates.isNotEmpty() && !pin.isNullOrBlank()
    }

    data class RemoteControlConfirm(val parsed: ParsedPairUri) : PairUriRoute
}

internal fun formatEndpointHostPort(raw: String, defaultPort: Int = 48989): String {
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

internal fun sanitizeDeepLinkDisplayText(
    raw: String,
    maxLen: Int,
    fallback: String = "",
): String = raw
    .filter { c -> !c.isISOControl() && c !in '\u202A'..'\u202E' && c !in '\u2066'..'\u2069' }
    .trim()
    .take(maxLen)
    .ifBlank { fallback }

internal fun resolvePairUriRoute(
    parsed: ParsedPairUri,
    nowUnixSecs: Long = System.currentTimeMillis() / 1000L,
): PairUriRoute {
    if (parsed.isExpired(nowUnixSecs)) return PairUriRoute.Expired
    if (parsed.scope == "collab") {
        return PairUriRoute.Collaboration(
            candidates = parsed.candidateTcpEndpoints(),
            pin = parsed.pin,
            expectedDeviceId = parsed.hostId.trim().takeIf { it.isNotBlank() },
        )
    }
    return PairUriRoute.RemoteControlConfirm(parsed)
}

internal fun connectCollabAcrossCandidates(
    candidates: List<String>,
    expectedDeviceId: String?,
    pin: String,
    connect: (endpoint: String, expectedDeviceId: String?, pin: String) -> String,
): Result<String> {
    var lastErr: Throwable? = null
    var paired: String? = null
    for (ep in candidates) {
        val attempt = runCatching { connect(ep, expectedDeviceId, pin) }
        if (attempt.isSuccess) {
            paired = attempt.getOrNull()
            break
        } else {
            lastErr = attempt.exceptionOrNull()
        }
    }
    return if (paired != null) {
        Result.success(paired)
    } else {
        Result.failure(lastErr ?: IllegalStateException("connect failed"))
    }
}

internal suspend fun connectCollabFromPairUri(
    context: Context,
    route: PairUriRoute.Collaboration,
): Result<String> {
    val pin = route.pin?.takeIf { it.isNotBlank() }
        ?: return Result.failure(IllegalArgumentException("missing collaboration pin"))
    if (route.candidates.isEmpty()) {
        return Result.failure(IllegalArgumentException("no collaboration candidates"))
    }
    if (PrismLinkPeerService.activeDaemon == null) {
        PrismLinkPeerService.setCollaboration(context, true)
        repeat(30) {
            if (PrismLinkPeerService.activeDaemon != null) return@repeat
            delay(100)
        }
    }
    val daemon = PrismLinkPeerService.activeDaemon
    val res = withContext(Dispatchers.IO) {
        if (daemon == null) {
            Result.failure<String>(IllegalStateException("collaboration daemon unavailable"))
        } else {
            connectCollabAcrossCandidates(
                candidates = route.candidates,
                expectedDeviceId = route.expectedDeviceId,
                pin = pin,
            ) { ep, expectedId, code ->
                daemon.connectPeer(ep, expectedId, code, false)
            }
        }
    }
    PrismLinkPeerService.refreshSnapshot()
    return res
}

internal fun buildDeepLinkConnectTarget(parsed: ParsedPairUri): ConnectTargetSnapshot =
    ConnectTargetSnapshot(
        candidates = parsed.candidateTcpEndpoints(),
        udpPort = parsed.udpPort,
        pin = parsed.pin.orEmpty(),
        hostId = parsed.hostId,
        // H-5: NEVER forward unrelated password or global relayKey to deep links
        password = "",
        relayServer = parsed.relayServer,
        relayKey = null,
        nameHint = parsed.hostName ?: "PrismLink Host",
        wolMac = null,
    )

internal fun buildPairedPeerConnectTarget(
    peer: AndroidPairedPeer,
    saved: SavedHostItem?,
    lan: AndroidDiscoveredHost?,
    settings: AndroidClientSettings,
): ConnectTargetSnapshot? {
    val addresses = buildList {
        lan?.primaryTcpAddr?.let(::add)
        if (saved != null) {
            add(saved.tcpAddr)
            addAll(saved.candidateAddrs)
        }
        addAll(peer.remoteEndpoints)
    }.filter { it.isNotBlank() }.distinct()
    val effectiveRelay = saved?.relayServer?.takeIf { it.isNotBlank() }
        ?: settings.defaultRelayServer.takeIf { it.isNotBlank() }
    if (addresses.isEmpty() && effectiveRelay.isNullOrBlank()) {
        return null
    }
    return ConnectTargetSnapshot(
        candidates = addresses,
        udpPort = lan?.udpPort?.toInt()
            ?: saved?.udpPort
            ?: if (peer.platformOs.equals("android", true)) 48989 else 48990,
        pin = "",
        hostId = peer.deviceId,
        password = "",
        relayServer = effectiveRelay,
        relayKey = if (effectiveRelay != null) settings.defaultRelayKey.ifBlank { null } else null,
        nameHint = peer.displayName,
        wolMac = saved?.wolMac ?: lan?.wolMac,
        autoUnlockOnConnect = saved?.autoUnlockOnConnect ?: false,
        overrideWidth = saved?.overrideWidth,
        overrideHeight = saved?.overrideHeight,
        overrideFps = saved?.overrideFps,
        overrideCodec = saved?.overrideCodec,
        overrideBitrateMbps = saved?.overrideBitrateMbps,
        overrideOrientation = saved?.overrideOrientation,
        overrideTouchMode = saved?.overrideTouchMode,
        overrideChroma444 = saved?.overrideChroma444,
    )
}

internal fun SavedHostItem.toConnectTarget(settings: AndroidClientSettings): ConnectTargetSnapshot =
    ConnectTargetSnapshot(
        candidates = candidateAddrs.ifEmpty {
            if (tcpAddr.isNotBlank()) listOf(tcpAddr) else emptyList()
        },
        udpPort = udpPort,
        pin = "",
        hostId = hostId,
        password = "",
        relayServer = relayServer ?: settings.defaultRelayServer.ifBlank { null },
        relayKey = settings.defaultRelayKey.ifBlank { null },
        nameHint = displayName,
        wolMac = wolMac,
        autoUnlockOnConnect = autoUnlockOnConnect,
        overrideWidth = overrideWidth,
        overrideHeight = overrideHeight,
        overrideFps = overrideFps,
        overrideCodec = overrideCodec,
        overrideBitrateMbps = overrideBitrateMbps,
        overrideOrientation = overrideOrientation,
        overrideTouchMode = overrideTouchMode,
        overrideChroma444 = overrideChroma444,
    )

internal fun AndroidDiscoveredHost.toConnectTarget(): ConnectTargetSnapshot =
    ConnectTargetSnapshot(
        candidates = listOf(primaryTcpAddr),
        udpPort = udpPort.toInt(),
        pin = "",
        hostId = hostId,
        password = "",
        relayServer = null,
        relayKey = null,
        nameHint = displayName,
        wolMac = wolMac,
    )

internal fun buildConnectConfig(
    target: ConnectTargetSnapshot,
    settings: AndroidClientSettings,
): AndroidConnectConfig {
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
        bitrateKbps = ((target.overrideBitrateMbps ?: settings.bitrateMbps) * 1000).toUInt(),
        chroma444 = target.overrideChroma444 ?: settings.chroma444,
        hdr10 = settings.hdr10,
        muteHostSpeakers = settings.muteHostSpeakers,
        requestAutoUnlock = target.autoUnlockOnConnect,
        audioLayout = settings.audioLayout,
    )
}
