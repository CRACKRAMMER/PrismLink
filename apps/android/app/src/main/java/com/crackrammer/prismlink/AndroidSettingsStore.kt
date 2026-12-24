package com.crackrammer.prismlink

import android.content.SharedPreferences
import org.json.JSONObject

enum class StreamOrientation { Auto, Landscape, System, Portrait }

data class AndroidClientSettings(
    val codec: String = "auto",
    val width: Int = 1920,
    val height: Int = 1080,
    val fps: Int = 60,
    val bitrateMbps: Int = 25,
    val chroma444: Boolean = false,
    val hdr10: Boolean = false,
    val audioLayout: String = "2.0",
    val muteHostSpeakers: Boolean = false,
    val aec3Enabled: Boolean = true,
    val streamOrientation: StreamOrientation = StreamOrientation.Auto,
    val showPointer: Boolean = true,
    val dragEnabled: Boolean = true,
    val defaultTouchMode: TouchControlMode = TouchControlMode.Trackpad,
    val trackpadSensitivity: Float = 1.35f,
    val defaultRelayServer: String = "",
    val defaultRelayKey: String = "",
    val keepScreenOn: Boolean = true,
    val autoUnlockOnConnect: Boolean = false,
    val notificationsEnabled: Boolean = true,
    val notifyOnChat: Boolean = true,
    val notifyOnFileTransfer: Boolean = true,
    val notifyOnDisconnect: Boolean = true,
) {
    fun shortSpecBadge(): String {
        val resTag = when {
            width == 3840 && height == 2160 -> "4K"
            width * 9 != height * 16 -> "${width}×${height}"
            else -> "${height}p"
        }
        val extra = buildList {
            if (chroma444) add("4:4:4")
            if (hdr10) add("HDR")
        }
        val suffix = if (extra.isNotEmpty()) " · ${extra.joinToString("/")}" else ""
        return "$resTag ${fps}fps$suffix"
    }
}

object AndroidSettingsStore {
    private const val KEY_JSON = "android_client_settings_v1"

    fun parseFromJson(raw: String?): AndroidClientSettings {
        if (raw.isNullOrBlank()) return AndroidClientSettings()
        return runCatching {
            val o = JSONObject(raw)
            val codec = o.optString("codec", "auto").lowercase().let {
                if (it in setOf("auto", "h264", "hevc", "av1")) it else "auto"
            }
            val layout = o.optString("audioLayout", "2.0").let {
                if (it in setOf("2.0", "5.1", "7.1")) it else "2.0"
            }
            val touchMode = runCatching {
                TouchControlMode.valueOf(o.optString("defaultTouchMode", TouchControlMode.Trackpad.name))
            }.getOrDefault(TouchControlMode.Trackpad)
            AndroidClientSettings(
                codec = codec,
                width = o.optInt("width", 1920).coerceIn(360, 3840),
                height = o.optInt("height", 1080).coerceIn(360, 3840),
                fps = o.optInt("fps", 60).coerceIn(30, 144),
                bitrateMbps = o.optInt("bitrateMbps", 25).coerceIn(5, 150),
                chroma444 = o.optBoolean("chroma444", false),
                hdr10 = o.optBoolean("hdr10", false),
                audioLayout = layout,
                muteHostSpeakers = o.optBoolean("muteHostSpeakers", false),
                aec3Enabled = o.optBoolean("aec3Enabled", true),
                streamOrientation = StreamOrientation.entries.firstOrNull { it.name == o.optString("streamOrientation") }
                    ?: StreamOrientation.Auto,
                showPointer = o.optBoolean("showPointer", true),
                dragEnabled = o.optBoolean("dragEnabled", true),
                defaultTouchMode = touchMode,
                trackpadSensitivity = o.optDouble("trackpadSensitivity", 1.35).toFloat().coerceIn(0.5f, 3.0f),
                defaultRelayServer = o.optString("defaultRelayServer", ""),
                defaultRelayKey = o.optString("defaultRelayKey", ""),
                keepScreenOn = o.optBoolean("keepScreenOn", true),
                autoUnlockOnConnect = o.optBoolean("autoUnlockOnConnect", false),
                notificationsEnabled = o.optBoolean("notificationsEnabled", true),
                notifyOnChat = o.optBoolean("notifyOnChat", true),
                notifyOnFileTransfer = o.optBoolean("notifyOnFileTransfer", true),
                notifyOnDisconnect = o.optBoolean("notifyOnDisconnect", true),
            )
        }.getOrDefault(AndroidClientSettings())
    }

    fun serializeToJson(s: AndroidClientSettings): String = JSONObject().apply {
        put("codec", s.codec)
        put("width", s.width)
        put("height", s.height)
        put("fps", s.fps)
        put("bitrateMbps", s.bitrateMbps)
        put("chroma444", s.chroma444)
        put("hdr10", s.hdr10)
        put("audioLayout", s.audioLayout)
        put("muteHostSpeakers", s.muteHostSpeakers)
        put("aec3Enabled", s.aec3Enabled)
        put("streamOrientation", s.streamOrientation.name)
        put("showPointer", s.showPointer)
        put("dragEnabled", s.dragEnabled)
        put("defaultTouchMode", s.defaultTouchMode.name)
        put("trackpadSensitivity", s.trackpadSensitivity.toDouble())
        put("defaultRelayServer", s.defaultRelayServer)
        put("defaultRelayKey", s.defaultRelayKey)
        put("keepScreenOn", s.keepScreenOn)
        put("autoUnlockOnConnect", s.autoUnlockOnConnect)
        put("notificationsEnabled", s.notificationsEnabled)
        put("notifyOnChat", s.notifyOnChat)
        put("notifyOnFileTransfer", s.notifyOnFileTransfer)
        put("notifyOnDisconnect", s.notifyOnDisconnect)
    }.toString()

    fun load(prefs: SharedPreferences): AndroidClientSettings = parseFromJson(prefs.getString(KEY_JSON, null))

    fun save(prefs: SharedPreferences, settings: AndroidClientSettings) {
        prefs.edit().putString(KEY_JSON, serializeToJson(settings)).apply()
    }
}
