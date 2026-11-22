package org.prismlink.android

import android.net.Uri

data class ParsedPairUri(
    val hostId: String,
    val hostName: String?,
    val addrs: List<String>,
    val tcpPort: Int,
    val udpPort: Int,
    val pin: String?,
    val expiresUnixSecs: Long?,
) {
    fun isExpired(nowUnixSecs: Long = System.currentTimeMillis() / 1000L): Boolean =
        expiresUnixSecs != null && nowUnixSecs > expiresUnixSecs

    fun primaryTcpEndpoint(): String? {
        val ip = addrs.firstOrNull() ?: return null
        return if (ip.contains(':')) "[$ip]:$tcpPort" else "$ip:$tcpPort"
    }
}

/**
 * Pure-Kotlin parser for compact `prismlink://pair?v=1&hid=...&addrs=...&pin=...` URIs
 * received via Android Deep-Link QR camera scan or clipboard paste.
 */
object PairUriParser {
    fun parse(raw: String?): ParsedPairUri? {
        val trimmed = raw?.trim() ?: return null
        if (!trimmed.startsWith("prismlink://pair?")) return null
        val uri = runCatching { Uri.parse(trimmed) }.getOrNull() ?: return null
        val hid = uri.getQueryParameter("hid") ?: uri.getQueryParameter("host") ?: return null
        if (hid.length < 8) return null

        val addrs = (uri.getQueryParameter("addrs") ?: "")
            .split(",")
            .map { it.trim().removePrefix("[").removeSuffix("]") }
            .filter { it.isNotEmpty() }
            .take(4)

        val tcpPort = uri.getQueryParameter("tcp")?.toIntOrNull()?.takeIf { it in 1..65535 } ?: 48989
        val udpPort = uri.getQueryParameter("udp")?.toIntOrNull()?.takeIf { it in 1..65535 } ?: 48990
        val pin = uri.getQueryParameter("pin")?.filter { it.isDigit() }?.takeIf { it.length == 6 }
        val exp = uri.getQueryParameter("exp")?.toLongOrNull()

        return ParsedPairUri(
            hostId = hid,
            hostName = uri.getQueryParameter("name")?.trim()?.takeIf { it.isNotEmpty() },
            addrs = addrs,
            tcpPort = tcpPort,
            udpPort = udpPort,
            pin = pin,
            expiresUnixSecs = exp,
        )
    }
}
