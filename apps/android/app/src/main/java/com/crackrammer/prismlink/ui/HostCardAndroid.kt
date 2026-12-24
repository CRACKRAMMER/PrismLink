package com.crackrammer.prismlink.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.SavedHostItem
import uniffi.prismlink_client_ffi.AndroidDiscoveredHost

fun linkBadgeTint(badge: String, colors: PrismColors): Color {
    val l = badge.lowercase()
    return when {
        l.contains("derp") || l.contains("relay") -> colors.statusDerp
        l.contains("tailscale") || l.contains("p2p") -> colors.statusP2p
        l.contains("lan") -> colors.statusLan
        else -> colors.statusOffline
    }
}

private fun guessHostIcon(name: String): ImageVector {
    val lower = name.lowercase()
    return when {
        lower.contains("mac") || lower.contains("book") || lower.contains("darwin") -> PrismIcons.Laptop
        lower.contains("linux") || lower.contains("arch") || lower.contains("cachy") ||
            lower.contains("ubuntu") || lower.contains("fedora") || lower.contains("kde") -> PrismIcons.Terminal
        else -> PrismIcons.Monitor
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun SavedHostCardAndroid(
    host: SavedHostItem,
    zh: Boolean,
    specBadge: String,
    connecting: Boolean,
    onConnect: () -> Unit,
    onToggleFavorite: () -> Unit,
    onEdit: () -> Unit,
    onWake: (() -> Unit)?,
    onCopyAddress: () -> Unit,
    onOpenSync: (() -> Unit)? = null,
    onRemove: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    val badgeColor = linkBadgeTint(host.linkBadge, colors)
    var menuExpanded by remember { mutableStateOf(false) }
    var confirmRemove by remember { mutableStateOf(false) }
    val osIcon = remember(host.displayName) { guessHostIcon(host.displayName) }

    Surface(
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .border(1.dp, colors.hairlineBorder, RoundedCornerShape(16.dp))
            .clickable(enabled = !connecting, onClick = onConnect),
        color = colors.cardSurface,
        tonalElevation = 0.dp,
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            // Tier 1: OS Avatar + Host Identity + Favorite + More Menu
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(42.dp)
                        .clip(RoundedCornerShape(11.dp))
                        .background(badgeColor.copy(alpha = 0.14f))
                        .border(1.dp, badgeColor.copy(alpha = 0.28f), RoundedCornerShape(11.dp)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = osIcon,
                        contentDescription = null,
                        tint = badgeColor,
                        modifier = Modifier.size(20.dp),
                    )
                }

                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = host.displayName,
                            color = colors.textPrimary,
                            fontSize = 15.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        if (!host.hostId.isNullOrBlank()) {
                            Icon(
                                imageVector = PrismIcons.ShieldCheck,
                                contentDescription = if (zh) "已互信配对" else "Trusted host",
                                tint = colors.statusLan,
                                modifier = Modifier.size(14.dp),
                            )
                        }
                    }

                    val endpointLine = buildString {
                        append(host.tcpAddr.ifBlank { host.relayServer ?: (if (zh) "中继节点" else "Relay host") })
                        if (!host.hostId.isNullOrBlank()) {
                            append(" · ")
                            append(host.hostId.takeLast(8).uppercase())
                        }
                    }
                    Text(
                        text = endpointLine,
                        color = colors.textMuted,
                        fontSize = 11.5.sp,
                        fontFamily = FontFamily.Monospace,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }

                Row(verticalAlignment = Alignment.CenterVertically) {
                    IconButton(
                        onClick = onToggleFavorite,
                        modifier = Modifier.size(40.dp),
                    ) {
                        Icon(
                            imageVector = if (host.favorite) PrismIcons.StarFilled else PrismIcons.StarOutline,
                            contentDescription = if (zh) "收藏主机" else "Toggle favorite",
                            tint = if (host.favorite) colors.statusDerp else colors.textMuted,
                            modifier = Modifier.size(18.dp),
                        )
                    }
                    Box {
                        IconButton(
                            onClick = onEdit,
                            modifier = Modifier.size(40.dp),
                        ) {
                            Icon(
                                imageVector = PrismIcons.Sliders,
                                contentDescription = if (zh) "单机设置与自动解锁" else "Host settings & auto-unlock",
                                tint = if (host.hasOverrides()) colors.accentPrimary else colors.textMuted,
                                modifier = Modifier.size(17.dp),
                            )
                        }
                        if (host.hasOverrides()) {
                            Box(
                                modifier = Modifier
                                    .align(Alignment.TopEnd)
                                    .padding(top = 8.dp, end = 8.dp)
                                    .size(7.dp)
                                    .clip(CircleShape)
                                    .background(colors.accentPrimary),
                            )
                        }
                    }
                    Box {
                        IconButton(
                            onClick = { menuExpanded = true },
                            modifier = Modifier.size(40.dp),
                        ) {
                            Icon(
                                imageVector = PrismIcons.MoreVert,
                                contentDescription = if (zh) "更多操作" else "More actions",
                                tint = colors.textMuted,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                        DropdownMenu(
                            expanded = menuExpanded,
                            onDismissRequest = { menuExpanded = false },
                            containerColor = colors.elevatedSurface,
                        ) {
                            DropdownMenuItem(
                                text = { Text(if (zh) "编辑主机信息" else "Edit Host", color = colors.textPrimary) },
                                leadingIcon = {
                                    Icon(PrismIcons.Edit, contentDescription = null, tint = colors.textSecondary, modifier = Modifier.size(16.dp))
                                },
                                onClick = {
                                    menuExpanded = false
                                    onEdit()
                                },
                            )
                            DropdownMenuItem(
                                text = { Text(if (zh) "复制地址" else "Copy Address", color = colors.textPrimary) },
                                leadingIcon = {
                                    Icon(PrismIcons.Copy, contentDescription = null, tint = colors.textSecondary, modifier = Modifier.size(16.dp))
                                },
                                onClick = {
                                    menuExpanded = false
                                    onCopyAddress()
                                },
                            )
                            if (onOpenSync != null) {
                                DropdownMenuItem(
                                    text = { Text(if (zh) "协同权限与同步" else "Sync & Permissions", color = colors.textPrimary) },
                                    leadingIcon = {
                                        Icon(PrismIcons.Share, contentDescription = null, tint = colors.accentPrimary, modifier = Modifier.size(16.dp))
                                    },
                                    onClick = {
                                        menuExpanded = false
                                        onOpenSync()
                                    },
                                )
                            }
                            if (onWake != null) {
                                DropdownMenuItem(
                                    text = { Text(if (zh) "局域网唤醒 (WoL)" else "Wake-on-LAN", color = colors.textPrimary) },
                                    leadingIcon = {
                                        Icon(PrismIcons.Power, contentDescription = null, tint = colors.statusLan, modifier = Modifier.size(16.dp))
                                    },
                                    onClick = {
                                        menuExpanded = false
                                        onWake()
                                    },
                                )
                            }
                            DropdownMenuItem(
                                text = { Text(if (zh) "移除主机" else "Remove Host", color = colors.statusDanger) },
                                leadingIcon = {
                                    Icon(PrismIcons.Trash, contentDescription = null, tint = colors.statusDanger, modifier = Modifier.size(16.dp))
                                },
                                onClick = {
                                    menuExpanded = false
                                    confirmRemove = true
                                },
                            )
                        }
                    }
                }
            }

            // Tier 2: Semantic Link Badge + Optional WoL / Multi-Path pills
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Row(
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(badgeColor.copy(alpha = 0.14f))
                        .padding(horizontal = 10.dp, vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(
                        modifier = Modifier
                            .size(6.dp)
                            .clip(CircleShape)
                            .background(badgeColor),
                    )
                    Text(
                        text = host.linkBadge,
                        color = badgeColor,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                    )
                }

                if (host.candidateAddrs.size > 1) {
                    Text(
                        text = "+${host.candidateAddrs.size - 1} ${if (zh) "路径" else "paths"}",
                        color = colors.textMuted,
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(colors.elevatedSurface)
                            .padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }

                if (host.autoUnlockOnConnect) {
                    Row(
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(colors.statusLan.copy(alpha = 0.14f))
                            .padding(horizontal = 8.dp, vertical = 4.dp),
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(
                            imageVector = PrismIcons.Key,
                            contentDescription = null,
                            tint = colors.statusLan,
                            modifier = Modifier.size(11.dp),
                        )
                        Text(
                            text = if (zh) "自动解锁" else "Auto-Unlock",
                            color = colors.statusLan,
                            fontSize = 10.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            softWrap = false,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }

                if (!host.wolMac.isNullOrBlank()) {
                    Text(
                        text = "WoL",
                        color = colors.textSecondary,
                        fontSize = 10.5.sp,
                        fontFamily = FontFamily.Monospace,
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(colors.elevatedSurface)
                            .padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }
            }

            HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)

            // Footer: Effective Config Spec + Primary Connect CTA
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    modifier = Modifier.weight(1f),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    Text(
                        text = specBadge,
                        color = colors.textSecondary,
                        fontSize = 11.5.sp,
                        fontFamily = FontFamily.Monospace,
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(colors.elevatedSurface)
                            .padding(horizontal = 10.dp, vertical = 5.dp),
                    )
                }

                Button(
                    enabled = !connecting,
                    onClick = onConnect,
                    shape = RoundedCornerShape(10.dp),
                    contentPadding = PaddingValues(horizontal = 16.dp, vertical = 8.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = colors.accentPrimary,
                        contentColor = colors.accentFg,
                    ),
                ) {
                    Text(
                        text = if (connecting) (if (zh) "连接中…" else "Dialing…") else (if (zh) "连接" else "Connect"),
                        fontSize = 13.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Icon(
                        imageVector = PrismIcons.ArrowForward,
                        contentDescription = null,
                        modifier = Modifier.size(15.dp),
                    )
                }
            }
        }
    }

    if (confirmRemove) {
        AlertDialog(
            onDismissRequest = { confirmRemove = false },
            containerColor = colors.cardSurface,
            titleContentColor = colors.textPrimary,
            textContentColor = colors.textSecondary,
            title = { Text(if (zh) "移除已保存主机？" else "Remove Saved Host?") },
            text = {
                Text(
                    if (zh) "将从列表中移除「${host.displayName}」。之后可通过局域网发现或扫码重新添加。"
                    else "Remove \"${host.displayName}\" from your saved hosts? You can re-add it via LAN scan or QR code.",
                )
            },
            confirmButton = {
                Button(
                    onClick = {
                        confirmRemove = false
                        onRemove()
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = colors.statusDanger, contentColor = Color.White),
                ) {
                    Text(if (zh) "移除" else "Remove")
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmRemove = false }) {
                    Text(if (zh) "取消" else "Cancel")
                }
            },
        )
    }
}

@Composable
fun DiscoveredLanHostCardAndroid(
    host: AndroidDiscoveredHost,
    zh: Boolean,
    connecting: Boolean,
    onConnect: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    Surface(
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .border(1.dp, colors.statusLan.copy(alpha = 0.35f), RoundedCornerShape(14.dp))
            .clickable(enabled = !connecting, onClick = onConnect),
        color = colors.cardSurface,
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 12.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                modifier = Modifier.weight(1f),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    modifier = Modifier
                        .size(38.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.statusLan.copy(alpha = 0.14f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = PrismIcons.Wifi,
                        contentDescription = null,
                        tint = colors.statusLan,
                        modifier = Modifier.size(18.dp),
                    )
                }
                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        text = host.displayName,
                        color = colors.textPrimary,
                        fontSize = 14.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = "${host.primaryTcpAddr} · ${host.linkBadge}",
                        color = colors.statusLan,
                        fontSize = 11.5.sp,
                        fontFamily = FontFamily.Monospace,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            OutlinedButton(
                enabled = !connecting,
                onClick = onConnect,
                shape = RoundedCornerShape(10.dp),
                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
            ) {
                Text(if (zh) "配对连接" else "Pair", fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold)
            }
        }
    }
}
