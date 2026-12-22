package com.crackrammer.prismlink.host

import uniffi.prismlink_client_ffi.AndroidPerPeerAcl
import uniffi.prismlink_client_ffi.AndroidPlayer

internal fun AndroidPerPeerAcl.permits(key: String): Boolean {
    val scope = key.substringBefore('.')
    val enabled = when (scope) {
        "clipboard" -> allowClipboard
        "files" -> allowFileShare
        "notifications" -> allowNotifications
        "media" -> allowMediaControl
        "telemetry" -> allowTelemetry
        else -> false
    }
    return enabled && rules["block.$scope"] != true && rules[key] != false
}

internal fun AndroidHostServiceSnapshot.canSend(key: String) =
    collaborationRunning && pairedPeers.any { !it.revoked && it.connected && it.acl.permits(key) }

internal fun AndroidPerPeerAcl.canControl(command: String): Boolean {
    val op = when (command) {
        "play", "pause" -> "play"
        "next", "previous", "seek" -> command
        "set_volume" -> "volume"
        "mute", "unmute" -> "mute"
        else -> return false
    }
    return permits("media.send.$op")
}

internal fun AndroidPlayer.address(): Pair<String, String> = deviceId to playerId

internal fun AndroidPlayer.supports(command: String): Boolean =
    playerId.isNotEmpty() && errorCode.isEmpty() && when (command) {
        "play", "pause" -> canPlayPause
        "previous" -> canPrevious
        "next" -> canNext
        "seek" -> canSeek && durationMs > 0uL
        "set_volume" -> canVolume
        "mute", "unmute" -> canMute
        else -> false
    }

internal fun syncEndpoint(raw: String): String {
    val addr = raw.trim()
    return when {
        addr.startsWith('[') && addr.endsWith(']') -> "$addr:48990"
        addr.startsWith('[') -> addr
        addr.count { it == ':' } > 1 -> "[$addr]:48990"
        ':' in addr -> addr
        else -> "$addr:48990"
    }
}

internal fun AndroidPerPeerAcl.valuesFor(prefix: String): List<String> = rules
    .filter { it.key.startsWith(prefix) && it.value }
    .keys.map { it.removePrefix(prefix) }.sorted()

internal fun AndroidPerPeerAcl.withValues(prefix: String, values: List<String>): AndroidPerPeerAcl {
    val next = rules.filterKeys { !it.startsWith(prefix) }.toMutableMap()
    values.filter(String::isNotBlank).forEach { next[prefix + it] = true }
    return copy(rules = next)
}

internal fun validSyncFolder(value: String) = value.isEmpty() ||
    (value.length <= 64 && value == value.trim() && !value.startsWith('.') && !value.endsWith('.') &&
        value.none { it.isISOControl() || it in "/\\:*?\"<>|" })
