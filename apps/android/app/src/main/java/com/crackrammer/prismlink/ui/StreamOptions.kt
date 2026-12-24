@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package com.crackrammer.prismlink.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import com.crackrammer.prismlink.AndroidClientSettings
import com.crackrammer.prismlink.StreamOrientation
import com.crackrammer.prismlink.TouchControlMode
import kotlin.math.roundToInt

internal val streamResolutions = listOf(
    Triple("480p", 854, 480), Triple("720p", 1280, 720), Triple("900p", 1600, 900),
    Triple("1080p", 1920, 1080), Triple("1200p", 1920, 1200), Triple("1440p", 2560, 1440),
    Triple("1600p", 2560, 1600), Triple("3440×1440", 3440, 1440), Triple("4K", 3840, 2160),
)
internal val streamFps = listOf(30, 60, 90, 120)

internal fun validStreamSize(width: Int, height: Int): Boolean =
    width in 360..3840 && height in 360..3840 && width % 2 == 0 && height % 2 == 0

internal fun StreamOrientation.label(zh: Boolean): String = when (this) {
    StreamOrientation.Auto -> zh.tr("自动匹配画面", "Auto (Match)")
    StreamOrientation.Landscape -> zh.tr("横屏", "Landscape")
    StreamOrientation.System -> zh.tr("跟随系统", "System")
    StreamOrientation.Portrait -> zh.tr("竖屏", "Portrait")
}

@Composable
private fun Choices(content: @Composable FlowRowScope.() -> Unit) {
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp), content = content)
}

@Composable
internal fun StreamOrientationOptions(zh: Boolean, orientation: StreamOrientation, onChange: (StreamOrientation) -> Unit) {
    SettingLabel(zh.tr("串流屏幕方向", "Stream orientation"))
    Choices {
        StreamOrientation.entries.forEach { mode ->
            SelectablePill(mode.label(zh), orientation == mode) { onChange(mode) }
        }
    }
}

internal fun TouchControlMode.label(zh: Boolean): String = when (this) {
    TouchControlMode.Trackpad -> zh.tr("触控板", "Trackpad")
    TouchControlMode.DirectTouch -> zh.tr("触屏直点", "Direct")
    TouchControlMode.Relative -> zh.tr("相对鼠标", "Relative")
}

@Composable
internal fun TouchOptions(zh: Boolean, current: TouchControlMode, onChange: (TouchControlMode) -> Unit) {
    SettingLabel(zh.tr("触摸模拟", "Touch input"))
    Choices {
        TouchControlMode.entries.forEach { mode ->
            SelectablePill(mode.label(zh), current == mode) { onChange(mode) }
        }
    }
    SyncDetail(zh.tr(
        "轻点左键，双指轻点或长按右键，双指滑动滚轮或双指缩放（仅观看也可缩放）。游戏视角可选相对鼠标。",
        "Tap to left-click, two-finger tap or hold to right-click. Two-finger slide to scroll or pinch to zoom (also available in view-only mode).",
    ))
}

@Composable
internal fun StreamQualityOptions(zh: Boolean, settings: AndroidClientSettings, onChange: (AndroidClientSettings) -> Unit) {
    val w = settings.width
    val h = settings.height
    var custom by remember { mutableStateOf(streamResolutions.none { it.second == w && it.third == h }) }
    var width by remember(w) { mutableStateOf(w.toString()) }
    var height by remember(h) { mutableStateOf(h.toString()) }
    SettingLabel(zh.tr("画质预设", "Quality presets"))
    Choices {
        fun matches(p: AndroidClientSettings) = p == settings
        val presets = listOf(
            zh.tr("节省流量", "Data saver") to settings.copy(width = 1280, height = 720, fps = 30, bitrateMbps = 8, chroma444 = false),
            zh.tr("均衡", "Balanced") to settings.copy(width = 1920, height = 1080, fps = 60, bitrateMbps = 25, chroma444 = false),
            zh.tr("锐利文字 4:4:4", "Crisp Text 4:4:4") to settings.copy(width = 1920, height = 1080, fps = 60, bitrateMbps = 40, chroma444 = true),
            zh.tr("高刷游戏", "High refresh") to settings.copy(width = 1920, height = 1080, fps = 120, bitrateMbps = 50, chroma444 = false),
            zh.tr("高清细节", "High detail") to settings.copy(width = 2560, height = 1440, fps = 60, bitrateMbps = 45, chroma444 = false),
            zh.tr("超高清", "Ultra HD") to settings.copy(width = 3840, height = 2160, fps = 60, bitrateMbps = 80, chroma444 = false),
        )
        presets.forEach { (label, next) ->
            SelectablePill(label, matches(next)) { custom = false; onChange(next) }
        }
    }
    SettingLabel(zh.tr("目标分辨率", "Target resolution") + " · ${w}×$h")
    Choices {
        streamResolutions.forEach { (label, px, py) ->
            SelectablePill(label, !custom && w == px && h == py) {
                custom = false
                onChange(settings.copy(width = px, height = py))
            }
        }
        SelectablePill(zh.tr("自定义", "Custom"), custom) { custom = true }
    }
    if (custom) {
        val px = width.toIntOrNull() ?: 0
        val py = height.toIntOrNull() ?: 0
        val valid = validStreamSize(px, py)
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            val numbers = KeyboardOptions(keyboardType = KeyboardType.Number)
            OutlinedTextField(width, { width = it.filter(Char::isDigit).take(4) }, modifier = Modifier.weight(1f),
                label = { Text(zh.tr("宽", "Width")) }, keyboardOptions = numbers, singleLine = true)
            OutlinedTextField(height, { height = it.filter(Char::isDigit).take(4) }, modifier = Modifier.weight(1f),
                label = { Text(zh.tr("高", "Height")) }, keyboardOptions = numbers, singleLine = true)
            TextButton(enabled = valid && (w != px || h != py), onClick = { onChange(settings.copy(width = px, height = py)) }) {
                Text(zh.tr("设定", "Set"))
            }
        }
        SyncDetail(zh.tr("宽/高 360–3840，均为偶数（支持竖屏投屏尺寸）", "Even sizes only, 360–3840 px (supports portrait casting)"))
    }
    SettingLabel(zh.tr("目标帧率", "Target frame rate"))
    Choices {
        streamFps.forEach { value ->
            SelectablePill("$value FPS", settings.fps.coerceAtMost(120) == value) { onChange(settings.copy(fps = value)) }
        }
    }
}

@Composable
internal fun StreamOptionsDialog(
    zh: Boolean,
    settings: AndroidClientSettings,
    actual: String,
    canChangeQuality: Boolean,
    apply: (AndroidClientSettings) -> Unit,
    dismiss: () -> Unit,
    onSaveAsGlobalDefault: ((AndroidClientSettings) -> Unit)? = null,
) {
    var draft by remember { mutableStateOf(settings) }
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text(zh.tr("本次串流", "Current session")) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                SyncTitle(zh.tr("接收画面", "Received") + " · " + actual)
                StreamOrientationOptions(zh, draft.streamOrientation) { draft = draft.copy(streamOrientation = it) }
                if (canChangeQuality) {
                    StreamQualityOptions(zh, draft) { draft = it }
                    SettingLabel(zh.tr("码率上限", "Bitrate limit") + " · ${draft.bitrateMbps} Mbps")
                    Slider(draft.bitrateMbps.toFloat(), { draft = draft.copy(bitrateMbps = it.roundToInt()) }, valueRange = 5f..150f)
                    SyncDetail(zh.tr("实际画质由主机协商。可点下方按钮保存为全局默认。", "The host negotiates quality. Save as global default below if desired."))
                } else SyncDetail(zh.tr("获得控制权后可请求调整画质。", "Take control to request quality changes."))
                TouchOptions(zh, draft.defaultTouchMode) { draft = draft.copy(defaultTouchMode = it) }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(zh.tr("触摸模拟拖动", "Simulate drag"), Modifier.weight(1f))
                    Switch(draft.dragEnabled, { draft = draft.copy(dragEnabled = it) })
                }
                SettingLabel(zh.tr("触控板灵敏度", "Trackpad sensitivity"))
                Slider(draft.trackpadSensitivity, { draft = draft.copy(trackpadSensitivity = it) }, valueRange = 0.5f..3f)
                if (onSaveAsGlobalDefault != null) {
                    OutlinedButton(
                        onClick = {
                            onSaveAsGlobalDefault(draft)
                            apply(draft)
                        },
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(zh.tr("应用并设为全局默认", "Apply & Save as Global Default"))
                    }
                }
            }
        },
        confirmButton = { TextButton(onClick = { apply(draft) }) { Text(zh.tr("仅本次应用", "Apply")) } },
        dismissButton = { TextButton(onClick = dismiss) { Text(zh.tr("取消", "Cancel")) } },
    )
}
