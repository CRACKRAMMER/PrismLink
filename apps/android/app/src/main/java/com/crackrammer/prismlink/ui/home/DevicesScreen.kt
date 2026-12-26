package com.crackrammer.prismlink.ui.home

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.AndroidClientSettings
import com.crackrammer.prismlink.DeviceFilter
import com.crackrammer.prismlink.SavedHostItem
import com.crackrammer.prismlink.deviceList
import com.crackrammer.prismlink.host.AndroidHostServiceSnapshot
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.ui.DiscoveredLanHostCardAndroid
import com.crackrammer.prismlink.ui.LocalPrismColors
import com.crackrammer.prismlink.ui.PairedDeviceSection
import com.crackrammer.prismlink.ui.PrismIcons
import com.crackrammer.prismlink.ui.PrismLinkMark
import com.crackrammer.prismlink.ui.SavedHostCardAndroid
import uniffi.prismlink_client_ffi.AndroidDiscoveredHost
import uniffi.prismlink_client_ffi.AndroidPairedPeer

@Composable
internal fun DevicesScreen(
    zh: Boolean,
    savedHosts: List<SavedHostItem>,
    discoveredHosts: List<AndroidDiscoveredHost>,
    settings: AndroidClientSettings,
    connecting: Boolean,
    scanningLan: Boolean,
    filterMode: DeviceFilter,
    onFilterModeChange: (DeviceFilter) -> Unit,
    searchQuery: String,
    onSearchQueryChange: (String) -> Unit,
    onConnectTarget: (ConnectTargetSnapshot) -> Unit,
    onConnectPaired: (AndroidPairedPeer) -> Unit,
    onOpenSyncPeer: (String) -> Unit,
    onOpenCollaboration: () -> Unit,
    onOpenQrScanner: () -> Unit,
    onScanLan: () -> Unit,
    onOpenManualAdd: () -> Unit,
    onToggleFavorite: (SavedHostItem) -> Unit,
    onEditHost: (SavedHostItem) -> Unit,
    onWakeHost: (SavedHostItem, String) -> Unit,
    onRemoveHost: (SavedHostItem) -> Unit,
    onShowNotice: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val colors = LocalPrismColors.current
    var devicesPeerSnap by remember { mutableStateOf(PrismLinkPeerService.currentSnapshot()) }
    DisposableEffect(Unit) {
        val listener: (AndroidHostServiceSnapshot) -> Unit = { devicesPeerSnap = it }
        PrismLinkPeerService.addSnapshotListener(listener)
        onDispose { PrismLinkPeerService.removeSnapshotListener(listener) }
    }
    val devices = remember(savedHosts, discoveredHosts, filterMode, searchQuery) {
        deviceList(savedHosts, discoveredHosts, filterMode, searchQuery)
    }
    val filteredSaved = devices.saved
    val unsavedDiscovered = devices.discovered
    val pairedPeerIds = remember(devicesPeerSnap.pairedPeers) {
        devicesPeerSnap.pairedPeers.filterNot { it.revoked }.mapTo(HashSet()) { it.deviceId }
    }
    val savedHostIds = remember(filteredSaved) {
        filteredSaved.mapNotNullTo(HashSet()) { it.hostId }
    }

    LazyColumn(
        modifier = modifier.fillMaxSize(),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item(key = "paired_devices") {
            PairedDeviceSection(
                zh = zh,
                excludeIds = savedHostIds,
                onRemote = onConnectPaired,
                onSelect = onOpenSyncPeer,
                onOpen = onOpenCollaboration,
            )
        }
        if (connecting) {
            item {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.accentSoft)
                        .border(1.dp, colors.accentPrimary.copy(alpha = 0.4f), RoundedCornerShape(12.dp))
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(16.dp),
                        strokeWidth = 2.dp,
                        color = colors.accentPrimary,
                    )
                    Text(
                        text = if (zh) "正在建立端到端加密串流通道…" else "Establishing encrypted stream…",
                        color = colors.textPrimary,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }

        if (devices.total > 0 || devices.hasCriteria) {
            if (devices.showSearch) {
                item {
                    OutlinedTextField(
                        value = searchQuery,
                        onValueChange = onSearchQueryChange,
                        placeholder = { Text(if (zh) "搜索主机名称或 IP…" else "Search hosts or IP…") },
                        leadingIcon = {
                            Icon(PrismIcons.Search, contentDescription = null, tint = colors.textMuted, modifier = Modifier.size(18.dp))
                        },
                        trailingIcon = {
                            if (searchQuery.isNotEmpty()) {
                                IconButton(onClick = { onSearchQueryChange("") }) {
                                    Icon(
                                        PrismIcons.Close,
                                        contentDescription = if (zh) "清空搜索" else "Clear search",
                                        tint = colors.textMuted,
                                        modifier = Modifier.size(16.dp),
                                    )
                                }
                            }
                        },
                        singleLine = true,
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }

            item {
                LazyRow(
                    modifier = Modifier.selectableGroup(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    val filters = listOf(
                        DeviceFilter.All to (if (zh) "全部 (${devices.total})" else "All (${devices.total})"),
                        DeviceFilter.Favorites to (if (zh) "收藏" else "Favorites"),
                        DeviceFilter.Lan to "LAN",
                        DeviceFilter.Remote to (if (zh) "异地/中继" else "Remote"),
                    )
                    items(filters) { (key, label) ->
                        val selected = filterMode == key
                        Row(
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(if (selected) colors.accentSoft else colors.cardSurface)
                                .border(
                                    1.dp,
                                    if (selected) colors.accentPrimary else colors.hairlineBorder,
                                    RoundedCornerShape(999.dp),
                                )
                                .selectable(selected = selected, role = Role.Tab) { onFilterModeChange(key) }
                                .padding(horizontal = 12.dp, vertical = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                        ) {
                            if (key == DeviceFilter.Favorites) {
                                Icon(
                                    imageVector = if (selected) PrismIcons.StarFilled else PrismIcons.StarOutline,
                                    contentDescription = null,
                                    tint = if (selected) colors.statusDerp else colors.textSecondary,
                                    modifier = Modifier.size(13.dp),
                                )
                            }
                            Text(
                                text = label,
                                color = if (selected) colors.accentPrimary else colors.textSecondary,
                                fontSize = 12.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                            )
                        }
                    }
                }
            }
        }

        // Newly discovered LAN hosts section
        if (unsavedDiscovered.isNotEmpty()) {
            item {
                Text(
                    text = if (zh) "局域网发现 (${unsavedDiscovered.size})" else "Discovered on LAN (${unsavedDiscovered.size})",
                    color = colors.statusLan,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
            items(unsavedDiscovered, key = { "lan:${it.hostId}:${it.primaryTcpAddr}" }) { lan ->
                DiscoveredLanHostCardAndroid(
                    host = lan,
                    zh = zh,
                    connecting = connecting,
                    onConnect = { onConnectTarget(lan.toConnectTarget()) },
                )
            }
        }

        // Saved Hosts list or Rich Empty State
        if (devices.noMatches) {
            item {
                Column(
                    modifier = Modifier.fillMaxWidth().padding(vertical = 24.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        if (zh) "没有符合条件的设备" else "No matching devices",
                        color = colors.textSecondary,
                        fontSize = 14.sp,
                    )
                    OutlinedButton(onClick = {
                        onSearchQueryChange("")
                        onFilterModeChange(DeviceFilter.All)
                    }) {
                        Text(if (zh) "清除搜索和筛选" else "Clear search and filters")
                    }
                }
            }
        } else if (devices.total == 0) {
            item {
                DevicesEmptyStateCard(
                    zh = zh,
                    scanningLan = scanningLan,
                    onOpenQrScanner = onOpenQrScanner,
                    onScanLan = onScanLan,
                    onOpenManualAdd = onOpenManualAdd,
                )
            }
        } else {
            if (filteredSaved.isNotEmpty() && unsavedDiscovered.isNotEmpty()) {
                item {
                    Text(
                        text = if (zh) "已保存设备 (${filteredSaved.size})" else "Saved Devices (${filteredSaved.size})",
                        color = colors.textSecondary,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.padding(top = 4.dp),
                    )
                }
            }
            items(filteredSaved, key = { it.id }) { host ->
                SavedHostCardAndroid(
                    host = host,
                    zh = zh,
                    specBadge = host.effectiveSpecBadge(settings),
                    connecting = connecting,
                    onConnect = { onConnectTarget(host.toConnectTarget(settings)) },
                    onToggleFavorite = { onToggleFavorite(host) },
                    onEdit = { onEditHost(host) },
                    onWake = host.wolMac?.let { mac -> { onWakeHost(host, mac) } },
                    onCopyAddress = {
                        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                        val addr = host.tcpAddr.ifBlank { host.relayServer.orEmpty() }
                        if (addr.isNotBlank()) {
                            PrismLinkPeerService.suppressNextClipboardHash(addr)
                            cm?.setPrimaryClip(ClipData.newPlainText("PrismLink Host", addr))
                            onShowNotice(if (zh) "已复制地址：$addr" else "Copied: $addr")
                        }
                    },
                    onOpenSync = host.hostId?.takeIf { it in pairedPeerIds }?.let { hid ->
                        { onOpenSyncPeer(hid) }
                    },
                    onRemove = { onRemoveHost(host) },
                )
            }
        }

        item { Spacer(modifier = Modifier.height(20.dp)) }
    }
}

@Composable
private fun DevicesEmptyStateCard(
    zh: Boolean,
    scanningLan: Boolean,
    onOpenQrScanner: () -> Unit,
    onScanLan: () -> Unit,
    onOpenManualAdd: () -> Unit,
) {
    val colors = LocalPrismColors.current
    Surface(
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = 18.dp)
            .clip(RoundedCornerShape(20.dp))
            .border(1.dp, colors.hairlineBorder, RoundedCornerShape(20.dp)),
        color = colors.cardSurface,
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 24.dp, vertical = 34.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            PrismLinkMark(size = 56.dp)
            Text(
                text = if (zh) "准备连接您的电脑" else "Ready to Connect Your PC",
                color = colors.textPrimary,
                fontSize = 17.sp,
                fontWeight = FontWeight.Bold,
            )
            Text(
                text = if (zh) {
                    "扫描电脑端 PrismLink 配对二维码，或点击扫描发现局域网内已运行的被控端主机。"
                } else {
                    "Scan the pairing QR code on your desktop PrismLink Host, or scan your local network."
                },
                color = colors.textSecondary,
                fontSize = 13.sp,
                textAlign = TextAlign.Center,
            )
            Spacer(modifier = Modifier.height(4.dp))
            Button(
                onClick = onOpenQrScanner,
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(12.dp),
                colors = ButtonDefaults.buttonColors(
                    containerColor = colors.accentPrimary,
                    contentColor = Color.White,
                ),
            ) {
                Icon(PrismIcons.QrCode, contentDescription = null, modifier = Modifier.size(16.dp))
                Spacer(modifier = Modifier.width(8.dp))
                Text(if (zh) "扫码配对主机" else "Scan Pairing QR")
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                OutlinedButton(
                    onClick = onScanLan,
                    enabled = !scanningLan,
                    modifier = Modifier.weight(1f),
                    shape = RoundedCornerShape(12.dp),
                ) {
                    Icon(PrismIcons.Wifi, contentDescription = null, modifier = Modifier.size(15.dp))
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(if (zh) "扫描局域网" else "Scan LAN", fontSize = 12.5.sp)
                }
                OutlinedButton(
                    onClick = onOpenManualAdd,
                    modifier = Modifier.weight(1f),
                    shape = RoundedCornerShape(12.dp),
                ) {
                    Icon(PrismIcons.Plus, contentDescription = null, modifier = Modifier.size(15.dp))
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(if (zh) "手动添加" else "Add Manual", fontSize = 12.5.sp)
                }
            }
        }
    }
}
