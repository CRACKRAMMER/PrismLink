package com.crackrammer.prismlink.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.net.Uri
import android.provider.OpenableColumns
import android.util.LruCache
import android.webkit.MimeTypeMap
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import com.crackrammer.prismlink.host.AndroidHostServiceSnapshot
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.host.canSend
import com.crackrammer.prismlink.host.permits
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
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

internal object SyncThumbnailCache {
    private val cache = LruCache<String, ImageBitmap>(48)

    fun get(key: String): ImageBitmap? = synchronized(cache) { cache.get(key) }

    fun put(key: String, bmp: ImageBitmap) {
        synchronized(cache) { cache.put(key, bmp) }
    }
}

private fun decodeBoundedImageBitmap(data: ByteArray): ImageBitmap? = runCatching {
    if (data.isEmpty()) return@runCatching null
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(data, 0, data.size, bounds)
    if (bounds.outWidth in 1..512 && bounds.outHeight in 1..512) {
        BitmapFactory.decodeByteArray(data, 0, data.size)?.asImageBitmap()
    } else {
        null
    }
}.getOrNull()

@Composable
internal fun rememberAsyncDecodedImage(cacheKey: String, data: ByteArray): ImageBitmap? {
    val cached = remember(cacheKey) { SyncThumbnailCache.get(cacheKey) }
    if (cached != null || data.isEmpty()) return cached
    val decoded by produceState<ImageBitmap?>(initialValue = null, key1 = cacheKey) {
        val bmp = withContext(Dispatchers.Default) {
            SyncThumbnailCache.get(cacheKey) ?: decodeBoundedImageBitmap(data)?.also {
                SyncThumbnailCache.put(cacheKey, it)
            }
        }
        value = bmp
    }
    return decoded
}

private fun guessMimeType(file: File): String {
    val ext = file.extension.lowercase()
    return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SyncInbox(zh: Boolean, snapshot: AndroidHostServiceSnapshot, notice: (String) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var export by remember { mutableStateOf<File?>(null) }
    var refreshNonce by remember { mutableIntStateOf(0) }
    var confirmDeletePath by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(confirmDeletePath) {
        if (confirmDeletePath != null) {
            delay(5000)
            confirmDeletePath = null
        }
    }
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
    val received by produceState<List<File>>(emptyList(), snapshot.pendingFiles, snapshot.sharedItems, refreshNonce) {
        value = withContext(Dispatchers.IO) {
            receivedEntries(File(context.filesDir, "received_files"))
        }
    }
    fun copy(value: String) {
        PrismLinkPeerService.suppressNextClipboardHash(value)
        context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("PrismLink", value))
        notice(zh.tr("已复制", "Copied"))
    }
    fun openReceivedFile(file: File) {
        runCatching {
            val uri = FileProvider.getUriForFile(context, "${context.packageName}.clipboard", file)
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, guessMimeType(file))
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            context.startActivity(Intent.createChooser(intent, zh.tr("打开文件", "Open file")))
        }.onFailure {
            notice(zh.tr("没有可打开此文件的应用", "No app available to open this file"))
        }
    }
    fun shareReceivedFile(file: File) {
        runCatching {
            val uri = FileProvider.getUriForFile(context, "${context.packageName}.clipboard", file)
            val intent = Intent(Intent.ACTION_SEND).apply {
                type = guessMimeType(file)
                putExtra(Intent.EXTRA_STREAM, uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            context.startActivity(Intent.createChooser(intent, zh.tr("分享文件", "Share file")))
        }.onFailure {
            notice(zh.tr("无法分享此文件", "Could not share file"))
        }
    }
    if (received.isNotEmpty()) SyncCard {
        SyncTitle(zh.tr("已接收文件", "Received files"))
        received.forEach { file ->
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(
                    file.relativeTo(File(context.filesDir, "received_files")).path,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    TextButton(onClick = { openReceivedFile(file) }) { Text(zh.tr("打开", "Open")) }
                    TextButton(onClick = { shareReceivedFile(file) }) { Text(zh.tr("分享", "Share")) }
                    TextButton(onClick = { export = file; saveFile.launch(file.name) }) { Text(zh.tr("另存为", "Save as")) }
                    val confirmingDelete = confirmDeletePath == file.absolutePath
                    TextButton(onClick = {
                        if (!confirmingDelete) {
                            confirmDeletePath = file.absolutePath
                            return@TextButton
                        }
                        confirmDeletePath = null
                        scope.launch {
                            val deleted = withContext(Dispatchers.IO) { runCatching { file.delete() }.getOrDefault(false) }
                            if (deleted) {
                                refreshNonce++
                                notice(zh.tr("已删除文件", "File deleted"))
                            } else {
                                notice(zh.tr("删除失败", "Delete failed"))
                            }
                        }
                    }) {
                        Text(
                            if (confirmingDelete) zh.tr("确认删除?", "Confirm?") else zh.tr("删除", "Delete"),
                            color = LocalPrismColors.current.statusDanger,
                        )
                    }
                }
            }
        }
    }
    if (snapshot.sharedItems.isNotEmpty()) SyncCard {
        SyncTitle(zh.tr("收到的文本与链接", "Shared text and links"))
        snapshot.sharedItems.forEach { item ->
            val text = item.text
            val isSafeWebUrl = item.isUrl &&
                (text.startsWith("https://", ignoreCase = true) || text.startsWith("http://", ignoreCase = true))
            SyncDetail(snapshot.pairedPeers.find { it.deviceId == item.deviceId }?.displayName ?: item.deviceId)
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(text, Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis)
                if (isSafeWebUrl) {
                    TextButton(onClick = {
                        runCatching {
                            context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(text)))
                        }.onFailure {
                            notice(zh.tr("无法打开链接", "Could not open URL"))
                        }
                    }) { Text(zh.tr("打开", "Open")) }
                }
                TextButton({ copy(text) }) { Text(zh.tr("复制", "Copy")) }
            }
        }
    }
    if (snapshot.canSend("clipboard.send.text") || snapshot.canSend("clipboard.send.image")) SyncCard {
        SyncTitle(zh.tr("发送本机剪贴板", "Push local clipboard"))
        SyncDetail(zh.tr("受 Android 后台限制时，可一键发送当前剪贴板文本或图片（自动跳过敏感内容）。", "Send current clipboard text or image on demand (sensitive items are skipped)."))
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            if (snapshot.canSend("clipboard.send.text")) {
                OutlinedButton(onClick = {
                    val cm = context.getSystemService(ClipboardManager::class.java)
                    val clip = runCatching { cm?.primaryClip }.getOrNull()
                    val text = if (clip != null && clip.itemCount > 0 &&
                        !PrismLinkPeerService.isSensitiveClipDescription(clip.description)
                    ) clip.getItemAt(0)?.text?.toString().orEmpty() else ""
                    if (text.isEmpty()) {
                        notice(zh.tr("剪贴板中没有可发送的文本", "No shareable text in clipboard"))
                    } else {
                        scope.launch {
                            val ok = peerAction(zh, notice) { daemon ->
                                val res = daemon.pushLocalClipboardText(text, false)
                                check(!res.startsWith("error:")) { res }
                            }
                            if (ok) notice(zh.tr("已发送剪贴板文本", "Clipboard text sent"))
                        }
                    }
                }) { Text(zh.tr("发送剪贴板文本", "Send clipboard text")) }
            }
            if (snapshot.canSend("clipboard.send.image")) {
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
        }
    }
    if (snapshot.clipboardHistory.isNotEmpty()) SyncCard {
        SyncTitle(zh.tr("剪贴板历史", "Clipboard history"))
        snapshot.clipboardHistory.take(10).forEach { item ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                val thumb = rememberAsyncDecodedImage(
                    cacheKey = "clip:${item.itemId}:${item.thumbnailBytes.size}",
                    data = item.thumbnailBytes,
                )
                if (thumb != null) {
                    Image(
                        bitmap = thumb,
                        contentDescription = null,
                        modifier = Modifier.size(44.dp).clip(RoundedCornerShape(8.dp)),
                    )
                }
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
