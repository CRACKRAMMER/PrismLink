package com.crackrammer.prismlink

import android.content.SharedPreferences
import org.json.JSONArray
import org.json.JSONObject

data class SavedHostItem(
    val displayName: String,
    val tcpAddr: String,
    val udpPort: Int,
    val hostId: String?,
    val linkBadge: String,
    val candidateAddrs: List<String> = if (tcpAddr.isNotBlank()) listOf(tcpAddr) else emptyList(),
    val wolMac: String? = null,
    val relayServer: String? = null,
    val favorite: Boolean = false,
    val autoUnlockOnConnect: Boolean = false,
    val overrideWidth: Int? = null,
    val overrideHeight: Int? = null,
    val overrideFps: Int? = null,
    val overrideCodec: String? = null,
    val overrideBitrateMbps: Int? = null,
    val overrideOrientation: String? = null,
    val overrideTouchMode: String? = null,
    val overrideChroma444: Boolean? = null,
    val id: String = computeStableId(hostId, tcpAddr, relayServer, displayName),
) {
    fun hasOverrides(): Boolean =
        autoUnlockOnConnect ||
            (overrideWidth != null && overrideHeight != null) ||
            overrideFps != null ||
            !overrideCodec.isNullOrBlank() ||
            overrideBitrateMbps != null ||
            !overrideOrientation.isNullOrBlank() ||
            !overrideTouchMode.isNullOrBlank() ||
            overrideChroma444 != null

    fun effectiveSpecBadge(global: AndroidClientSettings): String {
        val effW = overrideWidth ?: global.width
        val effH = overrideHeight ?: global.height
        val effFps = overrideFps ?: global.fps
        val effChroma444 = overrideChroma444 ?: global.chroma444
        val resTag = when {
            effW == 3840 && effH == 2160 -> "4K"
            effW * 9 != effH * 16 -> "${effW}×${effH}"
            effH >= 2160 -> "4K"
            effH >= 1440 -> "1440p"
            effH >= 1080 -> "1080p"
            else -> "${effH}p"
        }
        val extra = buildList {
            if (!overrideCodec.isNullOrBlank() && overrideCodec != "auto") add(overrideCodec.uppercase())
            if (overrideBitrateMbps != null) add("${overrideBitrateMbps}M")
            if (effChroma444) add("4:4:4")
            if (global.hdr10) add("HDR")
        }
        val suffix = if (extra.isNotEmpty()) " · ${extra.joinToString("/")}" else ""
        return "$resTag ${effFps}fps$suffix"
    }

    companion object {
        fun computeStableId(
            hostId: String?,
            tcpAddr: String,
            relayServer: String?,
            displayName: String,
        ): String {
            val hid = hostId?.trim().orEmpty()
            if (hid.isNotEmpty()) return "hid:$hid"
            val addr = tcpAddr.trim()
            if (addr.isNotEmpty()) return "addr:$addr"
            val relay = relayServer?.trim().orEmpty()
            return "relay:$relay:${displayName.trim()}"
        }
    }
}

object SavedHostStore {
    private const val KEY_HOSTS_JSON = "saved_hosts_v3_json"
    private const val LEGACY_V2_KEY = "saved_hosts_v2_json"

    internal fun isTailscaleCgnatAddr(tcpAddr: String): Boolean {
        val host = tcpAddr.trim().substringBeforeLast(':').removePrefix("[").removeSuffix("]")
        val parts = host.split('.')
        if (parts.size != 4) return false
        val first = parts[0].toIntOrNull() ?: return false
        val second = parts[1].toIntOrNull() ?: return false
        val third = parts[2].toIntOrNull() ?: return false
        val fourth = parts[3].toIntOrNull() ?: return false
        return first == 100 && second in 64..127 && third in 0..255 && fourth in 0..255
    }

    fun inferLinkBadge(tcpAddr: String, relayServer: String? = null): String = when {
        isTailscaleCgnatAddr(tcpAddr) -> "Tailscale P2P"
        tcpAddr.isBlank() && !relayServer.isNullOrBlank() -> "Relay"
        else -> "LAN"
    }

    fun parseFromJson(raw: String?): List<SavedHostItem> {
        if (raw.isNullOrBlank()) return emptyList()
        return runCatching {
            val arr = JSONArray(raw)
            buildList {
                for (i in 0 until arr.length()) {
                    val o = arr.getJSONObject(i)
                    val addr = o.optString("tcpAddr", "")
                    val relay = o.optString("relayServer", "").ifBlank { null }
                    val hid = o.optString("hostId", "").ifBlank { null }
                    val name = o.optString("displayName", "PrismLink Host")
                    if (addr.isNotBlank() || relay != null || hid != null) {
                        val candArr = o.optJSONArray("candidateAddrs")
                        val cands = buildList {
                            if (candArr != null) {
                                for (j in 0 until candArr.length()) {
                                    val c = candArr.optString(j, "").trim()
                                    if (c.isNotEmpty()) add(c)
                                }
                            }
                            if (isEmpty() && addr.isNotBlank()) add(addr)
                        }
                        val storedId = o.optString("id", "").ifBlank {
                            SavedHostItem.computeStableId(hid, addr, relay, name)
                        }
                        val ow = o.optInt("overrideWidth", 0).takeIf { it in 360..3840 }
                        val oh = o.optInt("overrideHeight", 0).takeIf { it in 360..3840 }
                        val ofps = o.optInt("overrideFps", 0).takeIf { it in 30..240 }
                        val ocodec = o.optString("overrideCodec", "").trim().lowercase()
                            .takeIf { it in setOf("auto", "h264", "hevc", "av1") }
                        val obit = o.optInt("overrideBitrateMbps", 0).takeIf { it in 5..150 }
                        val oorient = o.optString("overrideOrientation", "").trim()
                            .takeIf { name -> StreamOrientation.entries.any { it.name == name } }
                        val otouch = o.optString("overrideTouchMode", "").trim()
                            .takeIf { name -> TouchControlMode.entries.any { it.name == name } }
                        val ochroma = if (o.has("overrideChroma444") && !o.isNull("overrideChroma444")) {
                            o.optBoolean("overrideChroma444")
                        } else {
                            null
                        }
                        add(
                            SavedHostItem(
                                displayName = name,
                                tcpAddr = addr,
                                udpPort = o.optInt("udpPort", 48990),
                                hostId = hid,
                                linkBadge = inferLinkBadge(addr, relay),
                                candidateAddrs = cands,
                                wolMac = o.optString("wolMac", "").ifBlank { null },
                                relayServer = relay,
                                favorite = o.optBoolean("favorite", false),
                                autoUnlockOnConnect = o.optBoolean("autoUnlockOnConnect", false),
                                overrideWidth = if (ow != null && oh != null) ow else null,
                                overrideHeight = if (ow != null && oh != null) oh else null,
                                overrideFps = ofps,
                                overrideCodec = ocodec,
                                overrideBitrateMbps = obit,
                                overrideOrientation = oorient,
                                overrideTouchMode = otouch,
                                overrideChroma444 = ochroma,
                                id = storedId,
                            ),
                        )
                    }
                }
            }
        }.getOrDefault(emptyList())
    }

    fun serializeToJson(list: List<SavedHostItem>): String {
        val arr = JSONArray()
        for (it in list) {
            arr.put(
                JSONObject().apply {
                    put("id", it.id)
                    put("displayName", it.displayName)
                    put("tcpAddr", it.tcpAddr)
                    put("udpPort", it.udpPort)
                    put("hostId", it.hostId ?: "")
                    put("wolMac", it.wolMac ?: "")
                    put("relayServer", it.relayServer ?: "")
                    put("favorite", it.favorite)
                    put("autoUnlockOnConnect", it.autoUnlockOnConnect)
                    if (it.overrideWidth != null && it.overrideHeight != null) {
                        put("overrideWidth", it.overrideWidth)
                        put("overrideHeight", it.overrideHeight)
                    }
                    if (it.overrideFps != null) put("overrideFps", it.overrideFps)
                    if (!it.overrideCodec.isNullOrBlank()) put("overrideCodec", it.overrideCodec)
                    if (it.overrideBitrateMbps != null) put("overrideBitrateMbps", it.overrideBitrateMbps)
                    if (!it.overrideOrientation.isNullOrBlank()) put("overrideOrientation", it.overrideOrientation)
                    if (!it.overrideTouchMode.isNullOrBlank()) put("overrideTouchMode", it.overrideTouchMode)
                    if (it.overrideChroma444 != null) put("overrideChroma444", it.overrideChroma444)
                    val cands = JSONArray()
                    it.candidateAddrs.forEach { c -> cands.put(c) }
                    put("candidateAddrs", cands)
                },
            )
        }
        return arr.toString()
    }

    private fun sameHost(a: SavedHostItem, b: SavedHostItem): Boolean {
        if (a.id == b.id) return true
        if (!a.hostId.isNullOrBlank() && a.hostId == b.hostId) return true
        // Only match by tcpAddr when BOTH have a non-blank tcpAddr (prevents relay-only hosts colliding!)
        if (a.tcpAddr.isNotBlank() && a.tcpAddr == b.tcpAddr) return true
        return false
    }

    fun upsertList(current: List<SavedHostItem>, item: SavedHostItem): List<SavedHostItem> {
        val prev = current.firstOrNull { sameHost(it, item) }
        // NEVER wipe a previously pinned Ed25519 hostId on manual reconnect (H-3).
        val mergedHostId = item.hostId?.takeIf { it.isNotBlank() } ?: prev?.hostId
        val mergedRelay = item.relayServer?.takeIf { it.isNotBlank() } ?: prev?.relayServer
        val mergedTcp = item.tcpAddr.ifBlank { prev?.tcpAddr.orEmpty() }
        val mergedCands = item.candidateAddrs.filter { it.isNotBlank() }
            .ifEmpty { prev?.candidateAddrs.orEmpty() }
            .ifEmpty { if (mergedTcp.isNotBlank()) listOf(mergedTcp) else emptyList() }
        val merged = item.copy(
            tcpAddr = mergedTcp,
            hostId = mergedHostId,
            linkBadge = inferLinkBadge(mergedTcp, mergedRelay),
            candidateAddrs = mergedCands,
            favorite = prev?.favorite ?: item.favorite,
            wolMac = item.wolMac ?: prev?.wolMac,
            relayServer = mergedRelay,
            autoUnlockOnConnect = prev?.autoUnlockOnConnect ?: item.autoUnlockOnConnect,
            overrideWidth = item.overrideWidth ?: prev?.overrideWidth,
            overrideHeight = item.overrideHeight ?: prev?.overrideHeight,
            overrideFps = item.overrideFps ?: prev?.overrideFps,
            overrideCodec = item.overrideCodec ?: prev?.overrideCodec,
            overrideBitrateMbps = item.overrideBitrateMbps ?: prev?.overrideBitrateMbps,
            overrideOrientation = item.overrideOrientation ?: prev?.overrideOrientation,
            overrideTouchMode = item.overrideTouchMode ?: prev?.overrideTouchMode,
            overrideChroma444 = item.overrideChroma444 ?: prev?.overrideChroma444,
            id = SavedHostItem.computeStableId(mergedHostId, mergedTcp, mergedRelay, item.displayName),
        )
        val remaining = current.filterNot { sameHost(it, item) || sameHost(it, merged) }
        return (listOf(merged) + remaining)
            .sortedByDescending { it.favorite }
            .take(24)
    }

    /** Explicit host configuration save (allows clearing overrides & toggling auto-unlock off). */
    fun updateList(current: List<SavedHostItem>, targetId: String, updated: SavedHostItem): List<SavedHostItem> {
        val normalized = updated.copy(
            linkBadge = inferLinkBadge(updated.tcpAddr, updated.relayServer),
            candidateAddrs = updated.candidateAddrs.filter { it.isNotBlank() }
                .ifEmpty { if (updated.tcpAddr.isNotBlank()) listOf(updated.tcpAddr) else emptyList() },
            id = SavedHostItem.computeStableId(updated.hostId, updated.tcpAddr, updated.relayServer, updated.displayName),
        )
        var replaced = false
        val mapped = current.map { existing ->
            if (existing.id == targetId) {
                replaced = true
                normalized
            } else {
                existing
            }
        }
        val list = if (replaced) mapped else listOf(normalized) + mapped
        return list.sortedByDescending { it.favorite }.take(24)
    }

    fun load(prefs: SharedPreferences): List<SavedHostItem> {
        val raw = prefs.getString(KEY_HOSTS_JSON, null) ?: prefs.getString(LEGACY_V2_KEY, null)
        if (!raw.isNullOrBlank()) {
            return parseFromJson(raw)
        }
        val legacyAddr = prefs.getString("last_addr", null) ?: return emptyList()
        val legacyName = prefs.getString("last_name", "Linux-Desktop") ?: "Linux-Desktop"
        return listOf(
            SavedHostItem(
                displayName = legacyName,
                tcpAddr = legacyAddr,
                udpPort = 48990,
                hostId = null,
                linkBadge = inferLinkBadge(legacyAddr),
            ),
        )
    }

    fun upsert(prefs: SharedPreferences, item: SavedHostItem): List<SavedHostItem> {
        val next = upsertList(load(prefs), item)
        prefs.edit().putString(KEY_HOSTS_JSON, serializeToJson(next)).apply()
        return next
    }

    fun update(prefs: SharedPreferences, targetId: String, updated: SavedHostItem): List<SavedHostItem> {
        val next = updateList(load(prefs), targetId, updated)
        prefs.edit().putString(KEY_HOSTS_JSON, serializeToJson(next)).apply()
        return next
    }

    fun toggleFavorite(prefs: SharedPreferences, key: String): List<SavedHostItem> {
        val next = load(prefs).map {
            if (it.id == key || (key.isNotBlank() && it.tcpAddr == key)) {
                it.copy(favorite = !it.favorite)
            } else {
                it
            }
        }.sortedByDescending { it.favorite }
        prefs.edit().putString(KEY_HOSTS_JSON, serializeToJson(next)).apply()
        return next
    }

    fun remove(prefs: SharedPreferences, key: String): List<SavedHostItem> {
        val next = load(prefs).filterNot { it.id == key || (key.isNotBlank() && it.tcpAddr == key) }
        prefs.edit().putString(KEY_HOSTS_JSON, serializeToJson(next)).apply()
        return next
    }
}
