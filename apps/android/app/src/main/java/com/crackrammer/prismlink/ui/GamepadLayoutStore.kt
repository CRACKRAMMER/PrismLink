package com.crackrammer.prismlink.ui

import android.content.SharedPreferences
import org.json.JSONArray
import org.json.JSONObject

enum class VirtualControlKind {
    STICK_LEFT,
    STICK_RIGHT,
    DPAD,
    GAMEPAD_BUTTON,
    TRIGGER_LEFT,
    TRIGGER_RIGHT,
    PC_KEY,
    MOUSE_BUTTON,
}

data class VirtualControlPlacement(
    val id: String,
    val label: String,
    val kind: VirtualControlKind,
    /** Normalized horizontal center in [0.04, 0.96]. */
    val normX: Float,
    /** Normalized vertical center in [0.06, 0.94]. */
    val normY: Float,
    /** Uniform size multiplier in [0.65, 1.65]. */
    val scale: Float = 1.0f,
    val visible: Boolean = true,
    /** Bit position for `GAMEPAD_BUTTON`, or USB HID usage code for `PC_KEY`. */
    val code: Int = 0,
)

data class GamepadLayoutProfile(
    val id: String,
    val name: String,
    val opacity: Float = 0.58f,
    val controls: List<VirtualControlPlacement>,
)

/**
 * Pure-Kotlin persisted layout store for the drag-and-drop Virtual Gamepad & PC Key Layout Editor.
 * Supports multiple named profiles (`Standard Gamepad`, `FPS Quick Keys`, custom profiles) with
 * per-control `(normX, normY, scale, visible)` persistence.
 */
object GamepadLayoutStore {
    private const val KEY_PROFILES_JSON = "gamepad_layout_profiles_v1"
    private const val KEY_ACTIVE_ID = "gamepad_layout_active_id_v1"

    fun defaultStandardProfile(): GamepadLayoutProfile = GamepadLayoutProfile(
        id = "standard",
        name = "标准手柄",
        opacity = 0.58f,
        controls = listOf(
            VirtualControlPlacement("ls", "LS", VirtualControlKind.STICK_LEFT, 0.14f, 0.72f, 1.0f, true),
            VirtualControlPlacement("rs", "RS", VirtualControlKind.STICK_RIGHT, 0.72f, 0.76f, 0.95f, true),
            VirtualControlPlacement("dpad", "D-PAD", VirtualControlKind.DPAD, 0.28f, 0.80f, 0.95f, true),
            VirtualControlPlacement("lt", "L2", VirtualControlKind.TRIGGER_LEFT, 0.09f, 0.28f, 1.0f, true),
            VirtualControlPlacement("lb", "L1", VirtualControlKind.GAMEPAD_BUTTON, 0.19f, 0.28f, 1.0f, true, code = 9),
            VirtualControlPlacement("rb", "R1", VirtualControlKind.GAMEPAD_BUTTON, 0.81f, 0.28f, 1.0f, true, code = 10),
            VirtualControlPlacement("rt", "R2", VirtualControlKind.TRIGGER_RIGHT, 0.91f, 0.28f, 1.0f, true),
            VirtualControlPlacement("l3", "L3", VirtualControlKind.GAMEPAD_BUTTON, 0.07f, 0.50f, 0.85f, true, code = 7),
            VirtualControlPlacement("r3", "R3", VirtualControlKind.GAMEPAD_BUTTON, 0.93f, 0.50f, 0.85f, true, code = 8),
            VirtualControlPlacement("select", "SEL", VirtualControlKind.GAMEPAD_BUTTON, 0.42f, 0.88f, 0.85f, true, code = 4),
            VirtualControlPlacement("home", "HOME", VirtualControlKind.GAMEPAD_BUTTON, 0.50f, 0.88f, 0.85f, true, code = 5),
            VirtualControlPlacement("start", "STA", VirtualControlKind.GAMEPAD_BUTTON, 0.58f, 0.88f, 0.85f, true, code = 6),
            VirtualControlPlacement("btn_y", "Y", VirtualControlKind.GAMEPAD_BUTTON, 0.87f, 0.56f, 1.0f, true, code = 3),
            VirtualControlPlacement("btn_x", "X", VirtualControlKind.GAMEPAD_BUTTON, 0.81f, 0.68f, 1.0f, true, code = 2),
            VirtualControlPlacement("btn_b", "B", VirtualControlKind.GAMEPAD_BUTTON, 0.93f, 0.68f, 1.0f, true, code = 1),
            VirtualControlPlacement("btn_a", "A", VirtualControlKind.GAMEPAD_BUTTON, 0.87f, 0.80f, 1.0f, true, code = 0),
            VirtualControlPlacement("pc_esc", "Esc", VirtualControlKind.PC_KEY, 0.08f, 0.14f, 0.85f, true, code = 0x29),
            VirtualControlPlacement("pc_tab", "Tab", VirtualControlKind.PC_KEY, 0.17f, 0.14f, 0.85f, false, code = 0x2B),
            VirtualControlPlacement("pc_ctrl", "Ctrl", VirtualControlKind.PC_KEY, 0.83f, 0.14f, 0.85f, false, code = 0xE0),
            VirtualControlPlacement("pc_alt", "Alt", VirtualControlKind.PC_KEY, 0.92f, 0.14f, 0.85f, false, code = 0xE2),
        ),
    )

    fun defaultFpsPcProfile(): GamepadLayoutProfile = GamepadLayoutProfile(
        id = "pc_shooter",
        name = "PC 快捷键",
        opacity = 0.62f,
        controls = listOf(
            VirtualControlPlacement("pc_w", "W", VirtualControlKind.PC_KEY, 0.14f, 0.58f, 1.05f, true, code = 0x1A),
            VirtualControlPlacement("pc_a", "A", VirtualControlKind.PC_KEY, 0.08f, 0.72f, 1.05f, true, code = 0x04),
            VirtualControlPlacement("pc_s", "S", VirtualControlKind.PC_KEY, 0.14f, 0.84f, 1.05f, true, code = 0x16),
            VirtualControlPlacement("pc_d", "D", VirtualControlKind.PC_KEY, 0.20f, 0.72f, 1.05f, true, code = 0x07),
            VirtualControlPlacement("mouse_left", "LMB", VirtualControlKind.MOUSE_BUTTON, 0.90f, 0.42f, code = 1),
            VirtualControlPlacement("mouse_right", "RMB", VirtualControlKind.MOUSE_BUTTON, 0.80f, 0.42f, code = 3),
            VirtualControlPlacement("pc_shift", "Shift", VirtualControlKind.PC_KEY, 0.07f, 0.44f, 0.95f, true, code = 0xE1),
            VirtualControlPlacement("pc_space", "Space", VirtualControlKind.PC_KEY, 0.88f, 0.80f, 1.1f, true, code = 0x2C),
            VirtualControlPlacement("pc_r", "R", VirtualControlKind.PC_KEY, 0.80f, 0.64f, 0.95f, true, code = 0x15),
            VirtualControlPlacement("pc_e", "E", VirtualControlKind.PC_KEY, 0.91f, 0.64f, 0.95f, true, code = 0x08),
            VirtualControlPlacement("pc_esc", "Esc", VirtualControlKind.PC_KEY, 0.08f, 0.14f, 0.85f, true, code = 0x29),
            VirtualControlPlacement("pc_tab", "Tab", VirtualControlKind.PC_KEY, 0.17f, 0.14f, 0.85f, true, code = 0x2B),
            VirtualControlPlacement("pc_ctrl", "Ctrl", VirtualControlKind.PC_KEY, 0.82f, 0.14f, 0.85f, true, code = 0xE0),
            VirtualControlPlacement("pc_win", "Win", VirtualControlKind.PC_KEY, 0.92f, 0.14f, 0.85f, true, code = 0xE3),
        ),
    )

    fun defaultProfiles(): List<GamepadLayoutProfile> = listOf(
        defaultStandardProfile(),
        defaultFpsPcProfile(),
    )

    fun displayName(profile: GamepadLayoutProfile, zh: Boolean): String = when (profile.id) {
        "standard" -> if (zh) "标准手柄" else "Standard Pad"
        "pc_shooter" -> if (zh) "PC 快捷键" else "PC Quick Keys"
        else -> profile.name
    }

    fun serializeProfiles(profiles: List<GamepadLayoutProfile>): String {
        val arr = JSONArray()
        for (p in profiles) {
            val ctrlArr = JSONArray()
            for (c in p.controls) {
                ctrlArr.put(
                    JSONObject().apply {
                        put("id", c.id)
                        put("label", c.label)
                        put("kind", c.kind.name)
                        put("normX", c.normX.toDouble())
                        put("normY", c.normY.toDouble())
                        put("scale", c.scale.toDouble())
                        put("visible", c.visible)
                        put("code", c.code)
                    },
                )
            }
            arr.put(
                JSONObject().apply {
                    put("id", p.id)
                    put("name", p.name)
                    put("opacity", p.opacity.toDouble())
                    put("controls", ctrlArr)
                },
            )
        }
        return arr.toString()
    }

    fun parseProfiles(raw: String?): List<GamepadLayoutProfile> {
        if (raw.isNullOrBlank()) return defaultProfiles()
        return runCatching {
            val arr = JSONArray(raw)
            val parsed = buildList {
                for (i in 0 until arr.length()) {
                    val po = arr.getJSONObject(i)
                    val ctrlArr = po.optJSONArray("controls") ?: continue
                    val controls = buildList {
                        for (j in 0 until ctrlArr.length()) {
                            val co = ctrlArr.getJSONObject(j)
                            val kind = runCatching {
                                VirtualControlKind.valueOf(co.optString("kind", "GAMEPAD_BUTTON"))
                            }.getOrDefault(VirtualControlKind.GAMEPAD_BUTTON)
                            add(
                                VirtualControlPlacement(
                                    id = co.optString("id", "ctrl_$j"),
                                    label = co.optString("label", "?"),
                                    kind = kind,
                                    normX = co.optDouble("normX", 0.5).toFloat().coerceIn(0.04f, 0.96f),
                                    normY = co.optDouble("normY", 0.5).toFloat().coerceIn(0.06f, 0.94f),
                                    scale = co.optDouble("scale", 1.0).toFloat().coerceIn(0.65f, 1.65f),
                                    visible = co.optBoolean("visible", true),
                                    code = co.optInt("code", 0),
                                ),
                            )
                        }
                    }
                    if (controls.isNotEmpty()) {
                        add(
                            GamepadLayoutProfile(
                                id = po.optString("id", "profile_$i"),
                                name = po.optString("name", "Custom"),
                                opacity = po.optDouble("opacity", 0.58).toFloat().coerceIn(0.2f, 0.95f),
                                controls = controls,
                            ),
                        )
                    }
                }
            }
            parsed.ifEmpty { defaultProfiles() }
        }.getOrDefault(defaultProfiles())
    }

    fun updateControlPosition(
        profile: GamepadLayoutProfile,
        controlId: String,
        normX: Float,
        normY: Float,
    ): GamepadLayoutProfile = profile.copy(
        controls = profile.controls.map { c ->
            if (c.id == controlId) {
                c.copy(
                    normX = normX.coerceIn(0.04f, 0.96f),
                    normY = normY.coerceIn(0.06f, 0.94f),
                )
            } else {
                c
            }
        },
    )

    fun updateControlScale(
        profile: GamepadLayoutProfile,
        controlId: String,
        scale: Float,
    ): GamepadLayoutProfile = profile.copy(
        controls = profile.controls.map { c ->
            if (c.id == controlId) c.copy(scale = scale.coerceIn(0.65f, 1.65f)) else c
        },
    )

    fun toggleControlVisible(
        profile: GamepadLayoutProfile,
        controlId: String,
    ): GamepadLayoutProfile = profile.copy(
        controls = profile.controls.map { c ->
            if (c.id == controlId) c.copy(visible = !c.visible) else c
        },
    )

    fun load(prefs: SharedPreferences): Pair<List<GamepadLayoutProfile>, String> {
        val profiles = parseProfiles(prefs.getString(KEY_PROFILES_JSON, null))
        val activeId = prefs.getString(KEY_ACTIVE_ID, null)
            ?.takeIf { id -> profiles.any { it.id == id } }
            ?: profiles.first().id
        return profiles to activeId
    }

    fun save(prefs: SharedPreferences, profiles: List<GamepadLayoutProfile>, activeId: String) {
        prefs.edit()
            .putString(KEY_PROFILES_JSON, serializeProfiles(profiles))
            .putString(KEY_ACTIVE_ID, activeId)
            .apply()
    }
}
