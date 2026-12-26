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
    val addr = raw.trim().replace('：', ':').replace('。', '.').replace('．', '.')
        .filterNot(Char::isWhitespace)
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

internal enum class CollaborationPreset {
    MY_DEVICE,
    PARTNER,
    GUEST,
}

/**
 * Daily presets preserve explicit per-operation restrictions, including migrated denials.
 */
internal fun AndroidPerPeerAcl.applyPreset(preset: CollaborationPreset): AndroidPerPeerAcl = when (preset) {
    CollaborationPreset.MY_DEVICE -> copy(
        allowTelemetry = true,
        allowMediaControl = true,
        allowFileShare = true,
        allowClipboard = true,
        allowNotifications = true,
    )
    CollaborationPreset.PARTNER -> copy(
        allowTelemetry = true,
        allowMediaControl = true,
        allowFileShare = true,
        allowClipboard = false,
        allowNotifications = false,
        incomingRemoteControl = "ask",
    )
    CollaborationPreset.GUEST -> copy(
        allowTelemetry = false,
        allowMediaControl = false,
        allowFileShare = true,
        allowClipboard = false,
        allowNotifications = false,
        incomingRemoteControl = "deny",
    )
}

internal fun AndroidPerPeerAcl.directionSummary(
    zh: Boolean,
    group: String,
    actions: List<String>,
): String {
    val enabled = when (group) {
        "media" -> allowMediaControl
        "clipboard" -> allowClipboard
        "files" -> allowFileShare
        "notifications" -> allowNotifications
        else -> false
    }
    if (rules["block.$group"] == true) return if (zh) "始终禁止" else "Always blocked"
    if (!enabled) return if (zh) "关闭" else "Off"
    var localToPeer = false
    var peerToLocal = false
    for (op in actions) {
        val outDir = if (group == "media" && op == "state") "receive" else "send"
        val inDir = if (group == "media" && op == "state") "send" else "receive"
        if (rules["$group.$outDir.$op"] != false) localToPeer = true
        if (rules["$group.$inDir.$op"] != false) peerToLocal = true
    }
    return when {
        localToPeer && peerToLocal -> if (zh) "开启 · 双向" else "On · Two-way"
        localToPeer -> if (group == "media") {
            if (zh) "开启 · 仅控制对方" else "On · Control peer"
        } else {
            if (zh) "开启 · 仅本机→对方" else "On · Phone → Peer"
        }
        peerToLocal -> if (group == "media") {
            if (zh) "开启 · 仅对方控制" else "On · Peer controls"
        } else {
            if (zh) "开启 · 仅对方→本机" else "On · Peer → Phone"
        }
        else -> if (zh) "开启 · 无启用项" else "On · None active"
    }
}

internal val remoteActions = listOf("input", "gamepad", "clipboard", "files", "power")
internal enum class RemoteRestriction { DENIED, OFF, VIEW_ONLY, DAILY }

internal val AndroidPerPeerAcl.incomingPolicy: String
    get() = if (rules["block.remote"] == true) "deny" else incomingRemoteControl

internal fun AndroidPerPeerAcl.withIncomingPolicy(value: String) = copy(
    incomingRemoteControl = value,
    rules = if (value == "deny") rules else rules - "block.remote",
)

// Mirror PerPeerAcl::permits and host-core::device_policy::limit.
internal fun AndroidPerPeerAcl.remoteRestriction(action: String): RemoteRestriction? {
    if (incomingPolicy == "deny") return RemoteRestriction.DENIED
    if (rules["remote.$action"] == false) return RemoteRestriction.OFF
    if (rules["remote.input"] == false) return RemoteRestriction.VIEW_ONLY
    val operations = when (action) {
        "clipboard" -> listOf("text", "image")
        "files" -> listOf("file")
        else -> return null
    }
    return if (operations.any { !permits("$action.send.$it") || !permits("$action.receive.$it") }) {
        RemoteRestriction.DAILY
    } else null
}
