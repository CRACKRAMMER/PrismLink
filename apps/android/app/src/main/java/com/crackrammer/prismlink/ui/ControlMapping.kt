@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package com.crackrammer.prismlink.ui

import android.content.Context
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties

internal data class KeyChoice(val kind: VirtualControlKind, val code: Int, val label: String)

internal val keyboardChoices = buildList {
    fun addKey(code: Int, label: String) { add(KeyChoice(VirtualControlKind.PC_KEY, code, label)) }
    ('A'..'Z').forEachIndexed { index, c -> addKey(4 + index, c.toString()) }
    "1234567890".forEachIndexed { index, c -> addKey(30 + index, c.toString()) }
    listOf("Enter", "Esc", "Back", "Tab", "Space", "-", "=", "[", "]", "\\").forEachIndexed { i, s -> addKey(40 + i, s) }
    listOf("Ctrl", "Shift", "Alt", "Win").forEachIndexed { i, s -> addKey(224 + i, s) }
    listOf("→", "←", "↓", "↑").forEachIndexed { i, s -> addKey(79 + i, s) }
    repeat(12) { addKey(58 + it, "F${it + 1}") }
}
internal val mouseChoices = listOf("LMB", "MMB", "RMB").mapIndexed { i, s ->
    KeyChoice(VirtualControlKind.MOUSE_BUTTON, i + 1, s)
}
internal val padChoices = listOf("A", "B", "X", "Y", "SEL", "HOME", "STA", "L3", "R3", "L1", "R1").mapIndexed { i, s ->
    KeyChoice(VirtualControlKind.GAMEPAD_BUTTON, i, s)
}

internal val VirtualControlKind.remappable get() = this == VirtualControlKind.PC_KEY ||
    this == VirtualControlKind.GAMEPAD_BUTTON || this == VirtualControlKind.MOUSE_BUTTON

internal fun GamepadLayoutProfile.remap(id: String, binding: KeyChoice): GamepadLayoutProfile {
    if (binding !in keyboardChoices && binding !in mouseChoices && binding !in padChoices) return this
    return copy(controls = controls.map {
        if (it.id != id || !it.kind.remappable) it
        else it.copy(kind = binding.kind, code = binding.code, label = binding.label)
    })
}

@Composable
internal fun KeyMappingDialog(
    zh: Boolean,
    profile: GamepadLayoutProfile,
    current: String?,
    select: (String) -> Unit,
    apply: (GamepadLayoutProfile) -> Unit,
    close: () -> Unit,
) {
    var selectedId by remember { mutableStateOf(current) }
    var lastBoundNote by remember { mutableStateOf<String?>(null) }
    val selected = profile.controls.find { it.id == selectedId }
    AlertDialog(
        onDismissRequest = close,
        title = { Text(zh.tr("按键映射", "Button mapping")) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                SyncDetail(zh.tr("选择屏幕按键并指定映射（可连续修改多个按键，最后点击「完成」）。", "Pick on-screen controls to remap continuously; tap Done when finished."))
                lastBoundNote?.let { note ->
                    Text(note, color = LocalPrismColors.current.accentPrimary)
                }
                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    profile.controls.forEach { control ->
                        SelectablePill(if (control.visible) control.label else "(${control.label})", control.id == selectedId) {
                            selectedId = control.id
                            select(control.id)
                        }
                    }
                }
                if (selected != null) {
                    Row {
                        TextButton(onClick = {
                            apply(GamepadLayoutStore.toggleControlVisible(profile, selected.id))
                        }) { Text(if (selected.visible) zh.tr("隐藏", "Hide") else zh.tr("显示", "Show")) }
                        if (selected.id.startsWith("custom_")) {
                            TextButton(onClick = {
                                val next = profile.copy(controls = profile.controls.filterNot { it.id == selected.id })
                                apply(next)
                                selectedId = next.controls.firstOrNull()?.id
                                selectedId?.let(select)
                            }) { Text(zh.tr("删除", "Remove")) }
                        }
                    }
                    if (selected.kind.remappable) {
                        listOf(
                            zh.tr("鼠标 · 左键 / 中键 / 右键", "Mouse · Left / Middle / Right") to mouseChoices,
                            zh.tr("键盘", "Keyboard") to keyboardChoices,
                            zh.tr("手柄", "Gamepad") to padChoices,
                        ).forEach { (title, options) ->
                            SettingLabel(title)
                            FlowRow(horizontalArrangement = Arrangement.spacedBy(5.dp), verticalArrangement = Arrangement.spacedBy(5.dp)) {
                                options.forEach { option ->
                                    SelectablePill(option.label, selected.kind == option.kind && selected.code == option.code) {
                                        apply(profile.remap(selected.id, option))
                                        lastBoundNote = if (zh) "已更新映射 → ${option.label}" else "Bound → ${option.label}"
                                    }
                                }
                            }
                        }
                    } else SyncDetail(zh.tr("摇杆、方向键与扳机保留原功能。可拖动、隐藏或调整大小。", "Sticks, D-pad and triggers can be moved, hidden and resized."))
                }
            }
        },
        confirmButton = { TextButton(onClick = close) { Text(zh.tr("完成", "Done")) } },
        dismissButton = {
            TextButton(enabled = profile.controls.size < 32, onClick = {
                val id = generateSequence(1) { it + 1 }.map { "custom_$it" }.first { key -> profile.controls.none { it.id == key } }
                val next = VirtualControlPlacement(id, "Q", VirtualControlKind.PC_KEY, 0.5f, 0.47f, code = 0x14)
                apply(profile.copy(controls = profile.controls + next))
                select(id)
                selectedId = id
            }) { Text(zh.tr("添加按键", "Add button")) }
        },
    )
}

@Composable
internal fun MappingSettings(zh: Boolean) {
    val context = LocalContext.current
    val prefs = remember { context.getSharedPreferences("prismlink_gamepad_layout", Context.MODE_PRIVATE) }
    var layouts by remember { mutableStateOf(GamepadLayoutStore.load(prefs)) }
    val active = layouts.first.first { it.id == layouts.second }
    var editing by remember { mutableStateOf(false) }
    fun update(profile: GamepadLayoutProfile) {
        layouts = layouts.first.map { if (it.id == profile.id) profile else it } to profile.id
        GamepadLayoutStore.save(prefs, layouts.first, layouts.second)
    }
    SettingLabel(zh.tr("游戏按键映射", "Game button mapping"))
    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        layouts.first.forEach { profile ->
            SelectablePill(GamepadLayoutStore.displayName(profile, zh), profile.id == active.id) { update(profile) }
        }
    }
    OutlinedButton(onClick = { editing = true }) { Text(zh.tr("编辑布局与按键映射", "Edit layout and bindings")) }
    SyncDetail(zh.tr("串流时点悬浮球 → 游戏按键显示已选布局。键鼠与手柄分别需要主机授权。", "During streaming, tap the floating button → Game keys. Keyboard, mouse and gamepad access require host approval."))
    if (editing) Dialog(
        onDismissRequest = { editing = false },
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Surface(Modifier.fillMaxSize(), color = LocalPrismColors.current.canvasBg) {
            VirtualGamepadOverlay(
                profile = active, profiles = layouts.first, editMode = true, zh = zh,
                allowKeys = false, allowPad = false, onProfileChange = ::update,
                onSwitchProfile = { id -> update(layouts.first.first { it.id == id }) },
                onResetProfile = { GamepadLayoutStore.defaultProfiles().find { it.id == active.id }?.let(::update) },
                onExitEditMode = { editing = false }, onGamepadState = { _, _, _, _, _, _, _ -> }, onKey = { _, _ -> },
            )
        }
    }
}
