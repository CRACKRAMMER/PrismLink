package com.crackrammer.prismlink.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.AndroidHidMapper

private const val IME_SENTINEL = "\u200B"

private data class PcKeyDef(
    val label: String,
    val hidUsage: UShort,
    val icon: ImageVector? = null,
    val repeatable: Boolean = false,
)

private data class FullKeyDef(
    val normal: String,
    val shifted: String,
    val hidUsage: UShort,
    val weight: Float = 1f,
    val repeatable: Boolean = false,
)

private val PC_MAIN_KEYS = listOf(
    PcKeyDef("Esc", 0x29u),
    PcKeyDef("Tab", 0x2Bu),
    PcKeyDef("Up", 0x52u, PrismIcons.ArrowUp, repeatable = true),
    PcKeyDef("Down", 0x51u, PrismIcons.ArrowDown, repeatable = true),
    PcKeyDef("Left", 0x50u, PrismIcons.ArrowLeft, repeatable = true),
    PcKeyDef("Right", 0x4Fu, PrismIcons.ArrowRight, repeatable = true),
    PcKeyDef("Home", 0x4Au),
    PcKeyDef("End", 0x4Du),
    PcKeyDef("PgUp", 0x4Bu),
    PcKeyDef("PgDn", 0x4Eu),
    PcKeyDef("Del", 0x4Cu, repeatable = true),
    PcKeyDef("Bksp", 0x2Au, repeatable = true),
    PcKeyDef("Enter", 0x28u),
)

private val PC_FN_KEYS = (1..12).map { n ->
    PcKeyDef("F$n", (0x39 + n).toUShort())
}

private val FULL_PC_ROWS: List<List<FullKeyDef>> = listOf(
    listOf(
        FullKeyDef("`", "~", 0x35u),
        FullKeyDef("1", "!", 0x1Eu),
        FullKeyDef("2", "@", 0x1Fu),
        FullKeyDef("3", "#", 0x20u),
        FullKeyDef("4", "$", 0x21u),
        FullKeyDef("5", "%", 0x22u),
        FullKeyDef("6", "^", 0x23u),
        FullKeyDef("7", "&", 0x24u),
        FullKeyDef("8", "*", 0x25u),
        FullKeyDef("9", "(", 0x26u),
        FullKeyDef("0", ")", 0x27u),
        FullKeyDef("-", "_", 0x2Du),
        FullKeyDef("=", "+", 0x2Eu),
        FullKeyDef("⌫", "⌫", 0x2Au, 1.45f, repeatable = true),
    ),
    listOf(
        FullKeyDef("q", "Q", 0x14u),
        FullKeyDef("w", "W", 0x1Au),
        FullKeyDef("e", "E", 0x08u),
        FullKeyDef("r", "R", 0x15u),
        FullKeyDef("t", "T", 0x17u),
        FullKeyDef("y", "Y", 0x1Cu),
        FullKeyDef("u", "U", 0x18u),
        FullKeyDef("i", "I", 0x0Cu),
        FullKeyDef("o", "O", 0x12u),
        FullKeyDef("p", "P", 0x13u),
        FullKeyDef("[", "{", 0x2Fu),
        FullKeyDef("]", "}", 0x30u),
        FullKeyDef("\\", "|", 0x31u),
    ),
    listOf(
        FullKeyDef("a", "A", 0x04u),
        FullKeyDef("s", "S", 0x16u),
        FullKeyDef("d", "D", 0x07u),
        FullKeyDef("f", "F", 0x09u),
        FullKeyDef("g", "G", 0x0Au),
        FullKeyDef("h", "H", 0x0Bu),
        FullKeyDef("j", "J", 0x0Du),
        FullKeyDef("k", "K", 0x0Eu),
        FullKeyDef("l", "L", 0x0Fu),
        FullKeyDef(";", ":", 0x33u),
        FullKeyDef("'", "\"", 0x34u),
        FullKeyDef("⏎", "⏎", 0x28u, 1.7f),
    ),
    listOf(
        FullKeyDef("z", "Z", 0x1Du),
        FullKeyDef("x", "X", 0x1Bu),
        FullKeyDef("c", "C", 0x06u),
        FullKeyDef("v", "V", 0x19u),
        FullKeyDef("b", "B", 0x05u),
        FullKeyDef("n", "N", 0x11u),
        FullKeyDef("m", "M", 0x10u),
        FullKeyDef(",", "<", 0x36u),
        FullKeyDef(".", ">", 0x37u),
        FullKeyDef("/", "?", 0x38u),
        FullKeyDef("Space", "Space", 0x2Cu, 2.6f),
    ),
)

/**
 * Dual-mode PC Keyboard Deck for Android streaming:
 * - **System IME mode (default)**: Launches Android's native soft keyboard (Gboard/Sogou/etc.) for
 *   real-time typing. Printable ASCII characters are translated directly to real USB HID keycodes
 *   (working natively with sticky `Ctrl`/`Alt`/`Shift`/`Win` chords and SDDM password fields),
 *   while CJK / emoji text is injected cleanly over UTF-8 text injection.
 * - **Full PC mode**: Hides system IME and expands a compact built-in 4-row QWERTY + number + symbol
 *   keyboard ideal for landscape gaming, terminal shortcuts, and SDDM login.
 */
@Composable
fun PcVirtualKeyboardBar(
    onSendKey: (hidUsage: UShort, pressed: Boolean) -> Unit,
    onSendText: (String) -> Unit,
    onClose: () -> Unit,
    zh: Boolean = true,
    isAndroidHost: Boolean = false,
    onAndroidNavAction: ((String) -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    val keyboardController = LocalSoftwareKeyboardController.current
    val imeFocusRequester = remember { FocusRequester() }
    val batchFocusRequester = remember { FocusRequester() }
    val repeatScope = rememberCoroutineScope()

    var ctrlSticky by remember { mutableStateOf(false) }
    var altSticky by remember { mutableStateOf(false) }
    var shiftSticky by remember { mutableStateOf(false) }
    var winSticky by remember { mutableStateOf(false) }
    var showFnRow by remember { mutableStateOf(false) }
    var fullPcMode by remember { mutableStateOf(false) }
    var batchInjectMode by remember { mutableStateOf(false) }
    var batchText by remember { mutableStateOf("") }
    var imeField by remember { mutableStateOf(TextFieldValue(IME_SENTINEL, TextRange(1))) }

    fun releaseStickyModifiers() {
        if (ctrlSticky) {
            onSendKey(0xE0u, false)
            ctrlSticky = false
        }
        if (altSticky) {
            onSendKey(0xE2u, false)
            altSticky = false
        }
        if (shiftSticky) {
            onSendKey(0xE1u, false)
            shiftSticky = false
        }
        if (winSticky) {
            onSendKey(0xE3u, false)
            winSticky = false
        }
    }

    fun tapKeyWithModifiers(usage: UShort, extraShift: Boolean = false) {
        val tempShift = extraShift && !shiftSticky
        if (tempShift) onSendKey(0xE1u, true)
        onSendKey(usage, true)
        onSendKey(usage, false)
        if (tempShift) onSendKey(0xE1u, false)
        releaseStickyModifiers()
    }

    fun dispatchCommittedString(text: String) {
        val nonAscii = StringBuilder()
        fun flushNonAscii() {
            if (nonAscii.isNotEmpty()) {
                onSendText(nonAscii.toString())
                nonAscii.clear()
            }
        }
        for (ch in text) {
            val hid = AndroidHidMapper.asciiCharToHidKey(ch)
            if (hid != null) {
                flushNonAscii()
                tapKeyWithModifiers(hid.first, extraShift = hid.second)
            } else {
                nonAscii.append(ch)
            }
        }
        flushNonAscii()
    }

    LaunchedEffect(fullPcMode, batchInjectMode) {
        if (fullPcMode) {
            keyboardController?.hide()
        } else if (batchInjectMode) {
            runCatching { batchFocusRequester.requestFocus() }
            keyboardController?.show()
        } else {
            runCatching { imeFocusRequester.requestFocus() }
            keyboardController?.show()
        }
    }

    DisposableEffect(Unit) {
        onDispose {
            keyboardController?.hide()
            releaseStickyModifiers()
        }
    }

    Column(
        modifier = modifier
            .fillMaxWidth()
            .imePadding()
            .background(colors.hudGlass, RoundedCornerShape(topStart = 14.dp, topEnd = 14.dp))
            .border(1.dp, colors.hairlineBorder, RoundedCornerShape(topStart = 14.dp, topEnd = 14.dp))
            .navigationBarsPadding()
            .displayCutoutPadding()
            .padding(horizontal = 10.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        // Row 1: Mode switcher + sticky modifiers + F1-F12 + Ctrl+Alt+Del + Close
        LazyRow(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            item {
                KeyCap(
                    label = if (fullPcMode) {
                        if (zh) "切系统输入法" else "System IME"
                    } else {
                        if (zh) "内置全键盘" else "Full PC"
                    },
                    active = fullPcMode,
                ) {
                    fullPcMode = !fullPcMode
                    if (fullPcMode) batchInjectMode = false
                }
            }
            item {
                KeyCap(
                    label = if (zh) "批量注入/听写" else "Paste/Dictate",
                    active = batchInjectMode,
                ) {
                    batchInjectMode = !batchInjectMode
                    if (batchInjectMode) fullPcMode = false
                }
            }
            item {
                KeyCap("Ctrl", ctrlSticky) {
                    ctrlSticky = !ctrlSticky
                    onSendKey(0xE0u, ctrlSticky)
                }
            }
            item {
                KeyCap("Alt", altSticky) {
                    altSticky = !altSticky
                    onSendKey(0xE2u, altSticky)
                }
            }
            item {
                KeyCap("Shift", shiftSticky) {
                    shiftSticky = !shiftSticky
                    onSendKey(0xE1u, shiftSticky)
                }
            }
            item {
                KeyCap("Win", winSticky) {
                    winSticky = !winSticky
                    onSendKey(0xE3u, winSticky)
                }
            }
            item {
                KeyCap("F1–F12", showFnRow) {
                    showFnRow = !showFnRow
                }
            }
            if (isAndroidHost && onAndroidNavAction != null) {
                item {
                    KeyCap(if (zh) "返回" else "Back", false) { onAndroidNavAction("android_back") }
                }
                item {
                    KeyCap(if (zh) "主页" else "Home", false) { onAndroidNavAction("android_home") }
                }
            } else {
                item {
                    KeyCap("Ctrl+Alt+Del", false, danger = true) {
                        onSendKey(0xE0u, true)
                        onSendKey(0xE2u, true)
                        onSendKey(0x4Cu, true)
                        onSendKey(0x4Cu, false)
                        onSendKey(0xE2u, false)
                        onSendKey(0xE0u, false)
                    }
                }
            }
            item {
                KeyCap(label = "Close", active = false, icon = PrismIcons.Close) {
                    keyboardController?.hide()
                    releaseStickyModifiers()
                    onClose()
                }
            }
        }

        // Row 2: Navigation & Editing keys (arrows, Bksp, Del support hold-to-repeat)
        LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            items(PC_MAIN_KEYS) { k ->
                KeyCap(
                    label = k.label,
                    active = false,
                    icon = k.icon,
                    repeatable = k.repeatable,
                ) { tapKeyWithModifiers(k.hidUsage) }
            }
        }

        if (showFnRow) {
            LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                items(PC_FN_KEYS) { k ->
                    KeyCap(k.label, false) { tapKeyWithModifiers(k.hidUsage) }
                }
            }
        }

        if (batchInjectMode) {
            // Integrated batch UTF-8 / voice-dictation injection strip (unified with keyboard bar)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedTextField(
                    value = batchText,
                    onValueChange = { batchText = it },
                    placeholder = {
                        Text(
                            if (zh) "粘贴多字文本或语音听写，一次性 UTF-8 注入远端焦点…" else "Paste or dictate UTF-8 text to inject…",
                            fontSize = 12.sp,
                        )
                    },
                    singleLine = true,
                    modifier = Modifier
                        .weight(1f)
                        .focusRequester(batchFocusRequester),
                )
                Button(
                    enabled = batchText.isNotEmpty(),
                    onClick = {
                        if (batchText.isNotEmpty()) {
                            onSendText(batchText)
                            batchText = ""
                        }
                    },
                    colors = ButtonDefaults.buttonColors(
                        containerColor = colors.accentPrimary,
                        contentColor = Color.White,
                    ),
                ) {
                    Text(if (zh) "注入" else "Inject", fontSize = 12.5.sp)
                }
            }
        } else if (!fullPcMode) {
            // System IME real-time capture strip (ASCII -> true HID keycodes, CJK/Emoji -> UTF-8)
            val composingPreview = imeField.text.replace(IME_SENTINEL, "")
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.elevatedSurface)
                    .border(1.dp, colors.accentPrimary.copy(alpha = 0.45f), RoundedCornerShape(10.dp))
                    .clickable {
                        runCatching { imeFocusRequester.requestFocus() }
                        keyboardController?.show()
                    }
                    .padding(horizontal = 12.dp, vertical = 8.dp),
            ) {
                if (composingPreview.isEmpty()) {
                    Text(
                        text = if (zh) {
                            "系统输入法直输已就绪（中英文/数字/密码边打边发，点击唤起键盘）"
                        } else {
                            "System IME live typing active (ASCII → HID, Unicode → UTF-8; tap to show)"
                        },
                        color = colors.textMuted,
                        fontSize = 11.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                BasicTextField(
                    value = imeField,
                    onValueChange = { next ->
                        if (next.composition != null) {
                            // Keep pre-edit composition intact until user commits candidate.
                            imeField = next
                            return@BasicTextField
                        }
                        if (next.text.isEmpty()) {
                            // Sentinel deleted -> Backspace key!
                            tapKeyWithModifiers(0x2Au)
                            imeField = TextFieldValue(IME_SENTINEL, TextRange(1))
                            return@BasicTextField
                        }
                        val committed = next.text.replace(IME_SENTINEL, "")
                        if (committed.isNotEmpty()) {
                            dispatchCommittedString(committed)
                            imeField = TextFieldValue(IME_SENTINEL, TextRange(1))
                        } else {
                            imeField = TextFieldValue(IME_SENTINEL, TextRange(1))
                        }
                    },
                    singleLine = true,
                    textStyle = TextStyle(
                        color = colors.textPrimary,
                        fontSize = 13.sp,
                        fontFamily = FontFamily.Monospace,
                    ),
                    cursorBrush = SolidColor(colors.accentPrimary),
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Text,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Send,
                    ),
                    keyboardActions = KeyboardActions(
                        onSend = { tapKeyWithModifiers(0x28u) },
                        onDone = { tapKeyWithModifiers(0x28u) },
                    ),
                    modifier = Modifier
                        .fillMaxWidth()
                        .focusRequester(imeFocusRequester)
                        .onPreviewKeyEvent { kev ->
                            if (kev.type == KeyEventType.KeyDown) {
                                val nk = kev.nativeKeyEvent.keyCode
                                if (nk == android.view.KeyEvent.KEYCODE_ENTER || nk == android.view.KeyEvent.KEYCODE_NUMPAD_ENTER) {
                                    tapKeyWithModifiers(0x28u)
                                    return@onPreviewKeyEvent true
                                }
                                if (nk == android.view.KeyEvent.KEYCODE_DEL && imeField.composition == null && imeField.text.replace(IME_SENTINEL, "").isEmpty()) {
                                    tapKeyWithModifiers(0x2Au)
                                    return@onPreviewKeyEvent true
                                }
                            }
                            false
                        },
                )
            }
        } else {
            // Compact built-in 4-row QWERTY + Numbers + Symbols PC soft keyboard
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(5.dp),
            ) {
                FULL_PC_ROWS.forEach { rowKeys ->
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        rowKeys.forEach { k ->
                            val lbl = if (shiftSticky) k.shifted else k.normal
                            val latestTap by rememberUpdatedState { tapKeyWithModifiers(k.hidUsage) }
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .weight(k.weight)
                                    .height(40.dp)
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(colors.elevatedSurface)
                                    .border(1.dp, colors.hairlineBorder, RoundedCornerShape(8.dp))
                                    .then(
                                        if (k.repeatable) {
                                            Modifier.pointerInput(k.hidUsage) {
                                                detectTapGestures(
                                                    onPress = {
                                                        latestTap()
                                                        val job = repeatScope.launch {
                                                            delay(420L)
                                                            while (true) {
                                                                latestTap()
                                                                delay(65L)
                                                            }
                                                        }
                                                        try {
                                                            tryAwaitRelease()
                                                        } finally {
                                                            job.cancel()
                                                        }
                                                    },
                                                )
                                            }
                                        } else {
                                            Modifier.clickable { latestTap() }
                                        },
                                    ),
                            ) {
                                Text(
                                    text = lbl,
                                    color = colors.textPrimary,
                                    fontSize = if (lbl.length > 2) 10.5.sp else 12.5.sp,
                                    fontWeight = FontWeight.Medium,
                                    fontFamily = FontFamily.Monospace,
                                    maxLines = 1,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun KeyCap(
    label: String,
    active: Boolean,
    danger: Boolean = false,
    icon: ImageVector? = null,
    repeatable: Boolean = false,
    onClick: () -> Unit,
) {
    val colors = LocalPrismColors.current
    val scope = rememberCoroutineScope()
    val latestClick by rememberUpdatedState(onClick)
    val bg = when {
        danger -> colors.statusDanger.copy(alpha = 0.16f)
        active -> colors.accentSoft
        else -> colors.elevatedSurface
    }
    val fg = when {
        danger -> colors.statusDanger
        active -> colors.accentPrimary
        else -> colors.textPrimary
    }
    val border = when {
        danger -> colors.statusDanger.copy(alpha = 0.6f)
        active -> colors.accentPrimary
        else -> colors.hairlineBorder
    }

    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .heightIn(min = 40.dp)
            .clip(RoundedCornerShape(9.dp))
            .background(bg)
            .border(1.dp, border, RoundedCornerShape(9.dp))
            .then(
                if (repeatable) {
                    Modifier.pointerInput(label) {
                        detectTapGestures(
                            onPress = {
                                latestClick()
                                val job = scope.launch {
                                    delay(420L)
                                    while (true) {
                                        latestClick()
                                        delay(65L)
                                    }
                                }
                                try {
                                    tryAwaitRelease()
                                } finally {
                                    job.cancel()
                                }
                            },
                        )
                    }
                } else {
                    Modifier.clickable(onClick = { latestClick() })
                },
            )
            .padding(horizontal = 11.dp, vertical = 8.dp),
    ) {
        if (icon != null) {
            Icon(
                imageVector = icon,
                contentDescription = label,
                tint = fg,
                modifier = Modifier.size(15.dp),
            )
        } else {
            Text(
                text = label,
                color = fg,
                fontSize = 11.5.sp,
                fontWeight = FontWeight.SemiBold,
                fontFamily = FontFamily.Monospace,
            )
        }
    }
}
