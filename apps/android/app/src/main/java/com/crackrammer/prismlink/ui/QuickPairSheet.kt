package com.crackrammer.prismlink.ui

import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.PairUriParser
import com.crackrammer.prismlink.ParsedPairUri

/**
 * 3-tab Bottom Sheet for zero-friction device pairing:
 * 0 = Scan QR | 1 = Paste `prismlink://pair?` URI | 2 = Manual IP / Relay / PIN / Password
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun QuickPairSheet(
    zh: Boolean,
    initialTab: Int = 0,
    initialAddr: String,
    initialUdpPort: Int,
    initialRelayServer: String,
    initialRelayKey: String,
    connecting: Boolean,
    onOpenQrScanner: () -> Unit,
    onCollaborationPair: () -> Unit,
    onParsedUriConnect: (ParsedPairUri) -> Unit,
    onManualConnect: (
        addr: String,
        udpPort: Int,
        pin: String,
        password: String,
        relayServer: String,
        relayKey: String,
    ) -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalPrismColors.current
    val context = LocalContext.current
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    var activeTab by remember { mutableIntStateOf(initialTab.coerceIn(0, 2)) }

    var uriDraft by remember { mutableStateOf("") }
    val parsedUri = remember(uriDraft) { PairUriParser.parse(uriDraft.trim()) }

    var addrDraft by remember { mutableStateOf(initialAddr) }
    var udpDraft by remember { mutableStateOf(initialUdpPort.toString()) }
    var pinDraft by remember { mutableStateOf("") }
    var passwordDraft by remember { mutableStateOf("") }
    var relayDraft by remember { mutableStateOf(initialRelayServer) }
    var relayKeyDraft by remember { mutableStateOf(initialRelayKey) }
    var showAdvanced by remember { mutableStateOf(initialRelayServer.isNotBlank()) }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = colors.cardSurface,
        contentColor = colors.textPrimary,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .imePadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 6.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Text(
                text = if (zh) "添加或配对主机" else "Add or Pair Host",
                color = colors.textPrimary,
                fontSize = 18.sp,
                fontWeight = FontWeight.Bold,
            )

            OutlinedButton(onClick = onCollaborationPair, modifier = Modifier.fillMaxWidth()) {
                Icon(PrismIcons.Share, contentDescription = null, modifier = Modifier.size(18.dp))
                Spacer(modifier = Modifier.width(8.dp))
                Text(if (zh) "仅配对协同设备" else "Pair for collaboration")
            }
            Text(
                if (zh) "使用远控配对码连接主机" else "Connect with a remote host code",
                color = colors.textSecondary, fontSize = 13.sp,
            )

            // 3-tab segmented switcher
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(colors.elevatedSurface)
                    .padding(4.dp),
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                val tabs = listOf(
                    Triple(0, PrismIcons.QrCode, if (zh) "扫码" else "Scan QR"),
                    Triple(1, PrismIcons.Link, if (zh) "粘贴链接" else "Pair URI"),
                    Triple(2, PrismIcons.Sliders, if (zh) "手动连接" else "Manual"),
                )
                tabs.forEach { (idx, icon, label) ->
                    val selected = activeTab == idx
                    Row(
                        modifier = Modifier
                            .weight(1f)
                            .clip(RoundedCornerShape(9.dp))
                            .background(if (selected) colors.cardSurface else Color.Transparent)
                            .border(
                                width = if (selected) 1.dp else 0.dp,
                                color = if (selected) colors.hairlineBorder else Color.Transparent,
                                shape = RoundedCornerShape(9.dp),
                            )
                            .clickable { activeTab = idx }
                            .padding(vertical = 9.dp, horizontal = 6.dp),
                        horizontalArrangement = Arrangement.Center,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(
                            imageVector = icon,
                            contentDescription = null,
                            tint = if (selected) colors.accentPrimary else colors.textSecondary,
                            modifier = Modifier.size(15.dp),
                        )
                        Spacer(modifier = Modifier.width(5.dp))
                        Text(
                            text = label,
                            color = if (selected) colors.textPrimary else colors.textSecondary,
                            fontSize = 12.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                        )
                    }
                }
            }

            when (activeTab) {
                0 -> {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .background(colors.elevatedSurface)
                            .border(1.dp, colors.hairlineBorder, RoundedCornerShape(14.dp))
                            .padding(20.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(56.dp)
                                .clip(RoundedCornerShape(16.dp))
                                .background(colors.accentSoft),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = PrismIcons.QrCode,
                                contentDescription = null,
                                tint = colors.accentPrimary,
                                modifier = Modifier.size(28.dp),
                            )
                        }
                        Text(
                            text = if (zh) "扫描被控端配对二维码" else "Scan Host Pairing QR Code",
                            color = colors.textPrimary,
                            fontSize = 15.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            text = if (zh) {
                                "在电脑端 PrismLink「本机被控」或系统托盘打开配对二维码，扫码即可自动完成 Ed25519 指纹固定与免密配对。"
                            } else {
                                "Open the pairing QR code on your desktop PrismLink Host to pin its Ed25519 fingerprint and connect automatically."
                            },
                            color = colors.textSecondary,
                            fontSize = 12.5.sp,
                            textAlign = TextAlign.Center,
                        )
                        Button(
                            onClick = {
                                onDismiss()
                                onOpenQrScanner()
                            },
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(12.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = colors.accentPrimary,
                                contentColor = colors.accentFg,
                            ),
                        ) {
                            Icon(PrismIcons.QrCode, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(if (zh) "打开相机扫码" else "Open QR Camera")
                        }
                    }
                }

                1 -> {
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        OutlinedTextField(
                            value = uriDraft,
                            onValueChange = { uriDraft = it },
                            label = { Text(if (zh) "prismlink://pair? 配对链接" else "prismlink://pair? Link") },
                            placeholder = { Text("prismlink://pair?v=1&hid=...") },
                            minLines = 2,
                            maxLines = 4,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            OutlinedButton(
                                onClick = {
                                    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                                    val clip = runCatching { cm?.primaryClip }.getOrNull()
                                    val pasted = if (clip != null && clip.itemCount > 0) {
                                        clip.getItemAt(0)?.text?.toString()
                                    } else {
                                        null
                                    }
                                    if (!pasted.isNullOrBlank()) uriDraft = pasted.trim()
                                },
                                modifier = Modifier.weight(1f),
                                shape = RoundedCornerShape(10.dp),
                            ) {
                                Icon(PrismIcons.Clipboard, contentDescription = null, modifier = Modifier.size(15.dp))
                                Spacer(modifier = Modifier.width(6.dp))
                                Text(if (zh) "从剪贴板粘贴" else "Paste Clipboard")
                            }
                            Button(
                                enabled = parsedUri != null && !parsedUri.isExpired() && !connecting,
                                onClick = {
                                    parsedUri?.let {
                                        onDismiss()
                                        onParsedUriConnect(it)
                                    }
                                },
                                modifier = Modifier.weight(1f),
                                shape = RoundedCornerShape(10.dp),
                                colors = ButtonDefaults.buttonColors(
                                    containerColor = colors.accentPrimary,
                                    contentColor = colors.accentFg,
                                ),
                            ) {
                                Text(if (zh) "信任并连接" else "Trust & Connect")
                            }
                        }

                        if (uriDraft.isNotBlank()) {
                            if (parsedUri == null) {
                                Text(
                                    text = if (zh) "未识别到有效的 prismlink://pair? 链接" else "Invalid prismlink://pair? URI",
                                    color = colors.statusDanger,
                                    fontSize = 12.sp,
                                )
                            } else if (parsedUri.isExpired()) {
                                Text(
                                    text = if (zh) "该配对链接已过期，请在被控端刷新二维码" else "Pairing link expired; refresh on Host",
                                    color = colors.statusDanger,
                                    fontSize = 12.sp,
                                )
                            } else {
                                Column(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(12.dp))
                                        .background(colors.elevatedSurface)
                                        .border(1.dp, colors.statusLan.copy(alpha = 0.4f), RoundedCornerShape(12.dp))
                                        .padding(12.dp),
                                    verticalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    Text(
                                        text = parsedUri.hostName ?: "PrismLink Host",
                                        color = colors.textPrimary,
                                        fontSize = 14.sp,
                                        fontWeight = FontWeight.SemiBold,
                                    )
                                    Text(
                                        text = "ID: ${parsedUri.hostId.takeLast(12).uppercase()} · ${parsedUri.addrs.joinToString(", ").ifBlank { parsedUri.relayServer ?: "LAN" }}",
                                        color = colors.textSecondary,
                                        fontSize = 11.5.sp,
                                        fontFamily = FontFamily.Monospace,
                                    )
                                }
                            }
                        }
                    }
                }

                else -> {
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            OutlinedTextField(
                                value = addrDraft,
                                onValueChange = { addrDraft = it },
                                label = { Text(if (zh) "主机 IP:端口" else "Host IP:Port") },
                                placeholder = { Text("192.168.1.100:48989") },
                                singleLine = true,
                                modifier = Modifier.weight(1.4f),
                            )
                            OutlinedTextField(
                                value = udpDraft,
                                onValueChange = { udpDraft = it.filter(Char::isDigit).take(5) },
                                label = { Text("UDP") },
                                singleLine = true,
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                                modifier = Modifier.weight(0.6f),
                            )
                        }

                        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(
                                text = if (zh) "6 位一次性配对码（已配对可留空）" else "6-Digit Pairing PIN (optional if trusted)",
                                color = colors.textSecondary,
                                fontSize = 12.sp,
                            )
                            PinSixBoxMobile(value = pinDraft, onValueChange = { pinDraft = it })
                        }

                        OutlinedTextField(
                            value = passwordDraft,
                            onValueChange = { passwordDraft = it },
                            label = { Text(if (zh) "无人值守密码（可选，与 PIN 二选一）" else "Unattended Password (optional)") },
                            singleLine = true,
                            visualTransformation = PasswordVisualTransformation(),
                            modifier = Modifier.fillMaxWidth(),
                        )

                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable { showAdvanced = !showAdvanced }
                                .padding(vertical = 4.dp),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                text = if (zh) "自建中继 / 打洞服务器（可选）" else "Self-Hosted Relay Server (Optional)",
                                color = colors.accentPrimary,
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.Medium,
                            )
                            Text(
                                text = if (showAdvanced) (if (zh) "收起" else "Hide") else (if (zh) "展开" else "Show"),
                                color = colors.textMuted,
                                fontSize = 12.sp,
                            )
                        }

                        if (showAdvanced) {
                            OutlinedTextField(
                                value = relayDraft,
                                onValueChange = { relayDraft = it },
                                label = { Text(if (zh) "中继服务器地址" else "Relay Server") },
                                placeholder = { Text("relay.example.com:48995") },
                                singleLine = true,
                                modifier = Modifier.fillMaxWidth(),
                            )
                            OutlinedTextField(
                                value = relayKeyDraft,
                                onValueChange = { relayKeyDraft = it },
                                label = { Text(if (zh) "中继鉴权密钥（可选）" else "Relay Auth Key (optional)") },
                                singleLine = true,
                                visualTransformation = PasswordVisualTransformation(),
                                modifier = Modifier.fillMaxWidth(),
                            )
                        }

                        Button(
                            enabled = !connecting && (addrDraft.isNotBlank() || relayDraft.isNotBlank()),
                            onClick = {
                                val udp = udpDraft.toIntOrNull()?.coerceIn(1, 65535) ?: 48990
                                onDismiss()
                                onManualConnect(
                                    addrDraft.trim(),
                                    udp,
                                    pinDraft,
                                    passwordDraft,
                                    relayDraft.trim(),
                                    relayKeyDraft.trim(),
                                )
                            },
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(12.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = colors.accentPrimary,
                                contentColor = colors.accentFg,
                            ),
                        ) {
                            Text(
                                text = if (connecting) (if (zh) "连接中…" else "Dialing…") else (if (zh) "立即连接" else "Connect Now"),
                                fontSize = 14.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                    }
                }
            }

            Spacer(modifier = Modifier.height(10.dp))
        }
    }
}

@Composable
fun PinSixBoxMobile(
    value: String,
    onValueChange: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    BasicTextField(
        value = value,
        onValueChange = { raw -> onValueChange(raw.filter(Char::isDigit).take(6)) },
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
        textStyle = TextStyle(color = Color.Transparent),
        modifier = modifier.fillMaxWidth(),
        decorationBox = {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                repeat(6) { idx ->
                    val ch = value.getOrNull(idx)?.toString() ?: ""
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .height(48.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.elevatedSurface)
                            .border(
                                width = if (ch.isNotEmpty()) 1.8.dp else 1.dp,
                                color = if (ch.isNotEmpty()) colors.accentPrimary else colors.hairlineBorder,
                                shape = RoundedCornerShape(10.dp),
                            ),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = ch,
                            color = colors.textPrimary,
                            fontSize = 19.sp,
                            fontWeight = FontWeight.Bold,
                            fontFamily = FontFamily.Monospace,
                            textAlign = TextAlign.Center,
                        )
                    }
                }
            }
        },
    )
}
