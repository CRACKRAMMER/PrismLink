package com.crackrammer.prismlink

import java.net.URI
import java.net.URLDecoder
import java.nio.charset.StandardCharsets

data class ParsedPairUri(
    val hostId: String,
    val hostName: String?,
    val addrs: List<String>,
    val tcpPort: Int,
    val udpPort: Int,
    val pin: String?,
    val expiresUnixSecs: Long?,
    val relayServer: String? = null,
    val scope: String? = null,
) {
    fun isExpired(nowUnixSecs: Long = System.currentTimeMillis() / 1000L): Boolean =
        expiresUnixSecs != null && nowUnixSecs > expiresUnixSecs

    fun primaryTcpEndpoint(): String? = candidateTcpEndpoints().firstOrNull()

    fun candidateTcpEndpoints(): List<String> = addrs.map { ip ->
        if (ip.contains(':')) "[$ip]:$tcpPort" else "$ip:$tcpPort"
    }
}

/**
 * Pure-Kotlin/JVM parser for compact `prismlink://pair?v=1&hid=...&addrs=...&pin=...` URIs
 * received via Android Deep-Link, CameraX QR scan, or clipboard paste.
 */
object PairUriParser {
    private fun parseQueryParams(rawQuery: String?): Map<String, String> {
        if (rawQuery.isNullOrBlank()) return emptyMap()
        val out = LinkedHashMap<String, String>()
        for (pair in rawQuery.split('&')) {
            if (pair.isEmpty()) continue
            val eq = pair.indexOf('=')
            val key = if (eq >= 0) pair.substring(0, eq) else pair
            val rawVal = if (eq >= 0) pair.substring(eq + 1) else ""
            val decodedKey = runCatching {
                URLDecoder.decode(key, StandardCharsets.UTF_8.name())
            }.getOrDefault(key)
            val decodedVal = runCatching {
                URLDecoder.decode(rawVal, StandardCharsets.UTF_8.name())
            }.getOrDefault(rawVal)
            if (decodedKey.isNotEmpty()) {
                out[decodedKey] = decodedVal
            }
        }
        return out
    }

    fun parse(raw: String?): ParsedPairUri? {
        val trimmed = raw?.trim() ?: return null
        if (!trimmed.startsWith("prismlink://pair?", ignoreCase = true)) return null
        val uri = runCatching { URI(trimmed) }.getOrNull() ?: return null
        val params = parseQueryParams(uri.rawQuery)
        val hid = params["hid"] ?: params["host"] ?: return null
        if (hid.length < 8) return null

        val addrs = (params["addrs"] ?: "")
            .split(",")
            .map { it.trim().removePrefix("[").removeSuffix("]") }
            .filter { it.isNotEmpty() }
            .take(6)

        val tcpPort = params["tcp"]?.toIntOrNull()?.takeIf { it in 1..65535 } ?: 48989
        val udpPort = params["udp"]?.toIntOrNull()?.takeIf { it in 1..65535 } ?: 48990
        val pin = params["pin"]?.filter { it.isDigit() }?.takeIf { it.length == 6 }
        val exp = params["exp"]?.toLongOrNull()
        val relay = params["relay"]?.trim()?.takeIf { it.isNotEmpty() }
        val scope = params["scope"]?.trim()?.lowercase()?.takeIf { it.isNotEmpty() }

        return ParsedPairUri(
            hostId = hid,
            hostName = params["name"]?.trim()?.takeIf { it.isNotEmpty() },
            addrs = addrs,
            tcpPort = tcpPort,
            udpPort = udpPort,
            pin = pin,
            expiresUnixSecs = exp,
            relayServer = relay,
            scope = scope,
        )
    }
}
