package com.crackrammer.prismlink.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.crackrammer.prismlink.host.AndroidHostServiceSnapshot
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.host.canSend
import com.crackrammer.prismlink.host.permits
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.prismlink_client_ffi.AndroidPairedPeer
import java.io.File
import java.nio.file.Files
import java.nio.file.LinkOption
import java.util.UUID

private fun Context.stageForSending(uri: Uri, dir: File): File {
    val label = contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
        if (it.moveToFirst()) it.getString(0) else null
    }?.substringAfterLast('/')?.substringAfterLast('\\')?.take(120)
    val file = File(dir, label?.takeIf { it.isNotBlank() && it != "." && it != ".." } ?: "attachment")
    check(dir.mkdir())
    val limit = (dir.usableSpace - 64 * 1024 * 1024).coerceAtMost(16L shl 30)
    checkNotNull(contentResolver.openInputStream(uri)).use { input ->
        file.outputStream().use { output ->
            val bytes = ByteArray(64 * 1024)
            var total = 0L
            while (true) {
                val count = input.read(bytes)
                if (count < 0) break
                total += count
                check(total <= limit)
                output.write(bytes, 0, count)
            }
        }
    }
    return file
}

@Composable
internal fun SendContentCard(zh: Boolean, peer: AndroidPairedPeer, notice: (String) -> Unit) {
    if (!peer.acl.allowFileShare || peer.acl.rules["block.files"] == true) return
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var draft by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null && uri.scheme == "content") {
            scope.launch {
                busy = true
                try {
                    val sent = peerAction(zh, notice) { daemon ->
                        val dir = File(context.cacheDir, "sync-${UUID.randomUUID()}")
                        try {
                            val path = context.stageForSending(uri, dir)
                            daemon.sendFile(peer.deviceId, path.absolutePath)
                        } finally {
                            dir.deleteRecursively()
                        }
                    }
                    if (sent) notice(zh.tr("已发送文件", "File sent"))
                } finally { busy = false }
            }
        }
    }
    val url = draft.startsWith("https://") || draft.startsWith("http://")
    val allowed = peer.acl.permits(if (url) "files.send.url" else "files.send.text")
    SyncCard {
        SyncTitle(zh.tr("发送给 ${peer.displayName}", "Send to ${peer.displayName}"))
        OutlinedTextField(draft, { draft = it.take(8192) }, label = { Text(zh.tr("文本或链接", "Text or URL")) },
            modifier = Modifier.fillMaxWidth(), maxLines = 4)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick = { picker.launch(arrayOf("*/*")) }, enabled = peer.acl.permits("files.send.file") && !busy) {
                Text(zh.tr("选择文件", "Select file"))
            }
            Button(onClick = {
                val content = draft.trim()
                scope.launch {
                    if (peerAction(zh, notice) { it.shareUrlOrText(peer.deviceId, url, content, "", false) }) draft = ""
                }
            }, enabled = draft.isNotBlank() && allowed) { Text(zh.tr("发送", "Send")) }
        }
        if (busy) SyncDetail(zh.tr("等待接收确认与传输…", "Waiting for acceptance and transfer…"))
    }
}

// Android maintains aliases for private app data. Check the actual directory entry without
// following symbolic links instead of comparing path strings across those aliases.
internal fun receivedEntries(root: File): List<File> {
    if (!Files.isDirectory(root.toPath(), LinkOption.NOFOLLOW_LINKS)) return emptyList()
    val folders = root.listFiles().orEmpty().filter { folder ->
        !folder.isHidden && Files.isDirectory(folder.toPath(), LinkOption.NOFOLLOW_LINKS)
    }
    return (listOf(root) + folders).flatMap { folder ->
        folder.listFiles().orEmpty().filter {
            !it.isHidden && !it.name.endsWith(".part") && Files.isRegularFile(it.toPath(), LinkOption.NOFOLLOW_LINKS)
        }
    }.sortedByDescending(File::lastModified).take(20)
}

@Composable
internal fun SyncInbox(zh: Boolean, snapshot: AndroidHostServiceSnapshot, notice: (String) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var export by remember { mutableStateOf<File?>(null) }
    val saveFile = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
        val source = export
        if (uri != null && source != null) scope.launch {
            val ok = withContext(Dispatchers.IO) {
                runCatching {
                    checkNotNull(context.contentResolver.openOutputStream(uri)).use { out ->
                        source.inputStream().use { it.copyTo(out) }
                    }
                }.isSuccess
            }
            notice(if (ok) zh.tr("已保存文件", "File saved") else zh.tr("保存失败", "Save failed"))
        }
        export = null
    }
    val received by produceState<List<File>>(emptyList(), snapshot.pendingFiles, snapshot.sharedItems) {
        while (true) {
            value = withContext(Dispatchers.IO) {
                receivedEntries(File(context.filesDir, "received_files"))
            }
            kotlinx.coroutines.delay(5000)
        }
    }
    fun copy(value: String) {
        PrismLinkPeerService.suppressNextClipboardHash(value)
        context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("PrismLink", value))
        notice(zh.tr("已复制", "Copied"))
    }
    if (received.isNotEmpty()) SyncCard {
        SyncTitle(zh.tr("已接收文件", "Received files"))
        received.forEach { file ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(file.relativeTo(File(context.filesDir, "received_files")).path, Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis)
                TextButton({ export = file; saveFile.launch(file.name) }) { Text(zh.tr("另存为", "Save as")) }
            }
        }
    }
    if (snapshot.sharedItems.isNotEmpty()) SyncCard {
        SyncTitle(zh.tr("收到的文本与链接", "Shared text and links"))
        snapshot.sharedItems.forEach { item ->
            val text = item.text
            SyncDetail(snapshot.pairedPeers.find { it.deviceId == item.deviceId }?.displayName ?: item.deviceId)
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(text, Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis)
                TextButton({ copy(text) }) { Text(zh.tr("复制", "Copy")) }
            }
        }
    }
    if (snapshot.canSend("clipboard.send.image")) SyncCard {
        SyncTitle(zh.tr("剪贴板图片", "Clipboard image"))
        SyncDetail(zh.tr("仅在点击时读取，发送给允许图片同步的在线设备。", "Read on demand and send to online devices allowed to receive images."))
        OutlinedButton(onClick = {
            val cm = context.getSystemService(ClipboardManager::class.java)
            val clip = cm.primaryClip
            val uri = if (clip != null && clip.itemCount > 0 &&
                !PrismLinkPeerService.isSensitiveClipDescription(clip.description) && clip.description.hasMimeType("image/*")
            ) clip.getItemAt(0).uri else null
            if (uri == null || uri.scheme != "content" || uri.authority == "${context.packageName}.clipboard") {
                notice(zh.tr("没有可发送的图片", "No shareable image"))
            } else scope.launch {
                val ok = peerAction(zh, notice) { daemon ->
                    val bytes = checkNotNull(context.contentResolver.openInputStream(uri)).use { input ->
                        val buffer = ByteArray(64 * 1024)
                        val output = java.io.ByteArrayOutputStream()
                        while (true) {
                            val size = input.read(buffer)
                            if (size < 0) break
                            check(output.size() + size <= 16 * 1024 * 1024)
                            output.write(buffer, 0, size)
                        }
                        output.toByteArray()
                    }
                    check(daemon.pushLocalClipboardImage(bytes, false))
                }
                if (ok) notice(zh.tr("已发送图片", "Image sent"))
            }
        }) { Text(zh.tr("发送剪贴板图片", "Send clipboard image")) }
    }
    if (snapshot.clipboardHistory.isNotEmpty()) SyncCard {
        SyncTitle(zh.tr("剪贴板历史", "Clipboard history"))
        snapshot.clipboardHistory.take(10).forEach { item ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    SyncDetail(item.originDeviceName)
                    Text(item.previewText.ifBlank { item.mimeType }, maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
                val inline = item.inlineText
                val key = if (item.mimeType.startsWith("image/")) "clipboard.receive.image" else "clipboard.receive.text"
                val available = snapshot.pairedPeers.any { !it.revoked && it.deviceId == item.originDeviceId && it.acl.permits(key) }
                if (inline != null && (available || item.originDeviceId == snapshot.peerDeviceId)) {
                    TextButton({ copy(inline) }) { Text(zh.tr("复制", "Copy")) }
                } else if (available) {
                    TextButton(onClick = {
                        scope.launch {
                            if (peerAction(zh, notice) { it.copyClipboardBlob(item.originDeviceId, item.itemId) }) {
                                notice(zh.tr("已复制", "Copied"))
                            }
                        }
                    }) { Text(zh.tr("获取并复制", "Fetch and copy")) }
                }
            }
        }
    }
    if (snapshot.notifications.isNotEmpty()) SyncCard {
        SyncTitle(zh.tr("同步通知", "Notifications"))
        snapshot.notifications.take(12).forEach { item ->
            snapshot.pairedPeers.find { it.deviceId == item.deviceId }?.let { peer ->
                key(item.deviceId, item.key) {
                    var reply by remember { mutableStateOf("") }
                    HorizontalDivider()
                    SyncDetail("${peer.displayName} · ${item.appName}")
                    Text(item.title, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    if (item.body.isNotBlank()) SyncDetail(item.body.take(512))
                    val canReply = item.replyAction != null && peer.acl.permits("notifications.send.reply")
                    if (canReply) OutlinedTextField(reply, { reply = it.take(1024) }, modifier = Modifier.fillMaxWidth(),
                        label = { Text(zh.tr("快速回复", "Quick reply")) })
                    Row {
                        if (canReply) TextButton(
                            onClick = {
                                val body = reply.trim()
                                scope.launch {
                                    if (peerAction(zh, notice) { it.notificationAction(item.deviceId, item.key, item.replyAction, body) }) reply = ""
                                }
                            }, enabled = reply.isNotBlank() && peer.connected,
                        ) { Text(zh.tr("回复", "Reply")) }
                        TextButton(
                            onClick = { scope.launch { peerAction(zh, notice) { it.notificationAction(item.deviceId, item.key, null, "") } } },
                            enabled = peer.connected && peer.acl.permits("notifications.send.dismiss"),
                        ) { Text(zh.tr("清除", "Dismiss")) }
                    }
                }
            }
        }
    }
}
