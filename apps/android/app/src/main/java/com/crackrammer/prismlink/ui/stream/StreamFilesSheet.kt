package com.crackrammer.prismlink.ui.stream

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.TransferQueue
import com.crackrammer.prismlink.UploadChecks
import com.crackrammer.prismlink.androidFileSize
import com.crackrammer.prismlink.canTransferFiles
import com.crackrammer.prismlink.exportDownload
import com.crackrammer.prismlink.removeUpload
import com.crackrammer.prismlink.stageUpload
import com.crackrammer.prismlink.transferFailure
import com.crackrammer.prismlink.ui.LocalPrismColors
import com.crackrammer.prismlink.ui.PrismIcons
import com.crackrammer.prismlink.uploadDestination
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.prismlink_client_ffi.AndroidFileEntry
import uniffi.prismlink_client_ffi.AndroidFileTransferEvent
import uniffi.prismlink_client_ffi.PrismLinkAndroidClient
import java.io.File

internal fun launchStagedUpload(
    scope: CoroutineScope,
    context: Context,
    uri: Uri,
    targetDir: String,
    zh: Boolean,
    client: PrismLinkAndroidClient,
    uploadChecks: UploadChecks,
    stagedUploads: MutableMap<ULong, File>,
    isConnected: () -> Boolean,
    onStatusChange: (String?) -> Unit,
) {
    scope.launch(Dispatchers.IO) {
        var staged: File? = null
        try {
            val displayName = context.contentResolver.query(uri, null, null, null, null)?.use { c ->
                val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0 && c.moveToFirst()) c.getString(idx) else null
            } ?: "upload_${System.currentTimeMillis()}"
            val tmp = stageUpload(context.cacheDir, displayName) { context.contentResolver.openInputStream(uri) }
            staged = tmp
            withContext(Dispatchers.Main) {
                onStatusChange(if (zh) "正在确认上传目录…" else "Checking upload folder…")
                check(
                    uploadChecks.ready(
                        targetDir,
                        connected = isConnected,
                        list = { client.fileBrowserList(it) },
                    ),
                )
                check(client.sessionPermissions().canTransferFiles(client.controlState().isController))
                val id = client.uploadFile(tmp.absolutePath, targetDir)
                check(id != 0uL)
                stagedUploads[id] = tmp
                staged = null
                onStatusChange(if (zh) "已加入上传队列 · ${tmp.name}" else "Upload queued · ${tmp.name}")
            }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            withContext(Dispatchers.Main) {
                onStatusChange(if (zh) "无法读取或发送文件，请重试" else "Cannot read or send the file. Try again.")
            }
        } finally {
            staged?.let(::removeUpload)
        }
    }
}

internal fun launchExportDownload(
    scope: CoroutineScope,
    context: Context,
    src: File,
    uri: Uri,
    zh: Boolean,
    onStatusChange: (String?) -> Unit,
) {
    scope.launch(Dispatchers.IO) {
        val ok = runCatching {
            exportDownload(src) { context.contentResolver.openOutputStream(uri) }
        }.isSuccess
        withContext(Dispatchers.Main) {
            onStatusChange(
                if (ok) {
                    if (zh) "已导出 · ${src.name}" else "Exported ${src.name}"
                } else {
                    if (zh) "无法导出 · ${src.name}" else "Export failed · ${src.name}"
                },
            )
        }
    }
}

@Composable
internal fun IncomingFileOfferDialog(
    zh: Boolean,
    offer: AndroidFileTransferEvent,
    canTransferFiles: Boolean,
    onAccept: () -> Unit,
    onDecline: () -> Unit,
) {
    val colors = LocalPrismColors.current
    AlertDialog(
        onDismissRequest = onDecline,
        containerColor = colors.cardSurface,
        titleContentColor = colors.textPrimary,
        textContentColor = colors.textSecondary,
        title = { Text(if (zh) "接收此文件？" else "Accept Incoming File?") },
        text = {
            val size = androidFileSize(offer.totalBytes)
            Text("${offer.filename} ($size)")
        },
        confirmButton = {
            Button(
                enabled = canTransferFiles,
                onClick = onAccept,
                colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
            ) {
                Text(if (zh) "接收保存" else "Accept")
            }
        },
        dismissButton = {
            TextButton(onClick = onDecline) {
                Text(if (zh) "拒绝" else "Decline")
            }
        },
    )
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun StreamFilesSheet(
    zh: Boolean,
    client: PrismLinkAndroidClient,
    remotePath: String,
    remoteEntries: List<AndroidFileEntry>,
    browserAvailable: Boolean?,
    canTransferFiles: Boolean,
    transfers: TransferQueue,
    fileStatusText: String?,
    newFolderName: String,
    onNewFolderNameChange: (String) -> Unit,
    exportingPath: String?,
    onRequestUpload: (String) -> Unit,
    onRequestExport: (File) -> Unit,
    onRefresh: () -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalPrismColors.current
    val scope = rememberCoroutineScope()
    val fileList = rememberLazyListState()
    var showHistory by remember(remotePath) { mutableStateOf(false) }
    var confirmDeletePath by remember(remotePath, browserAvailable, canTransferFiles) { mutableStateOf<String?>(null) }
    val destination = uploadDestination(remotePath, browserAvailable)
    LaunchedEffect(remotePath) { fileList.scrollToItem(0) }
    val filesSheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = filesSheetState,
        dragHandle = {
            if (WindowInsets.isImeVisible) Spacer(Modifier.height(14.dp))
            else BottomSheetDefaults.DragHandle()
        },
        containerColor = colors.cardSurface,
        contentColor = colors.textPrimary,
    ) {
        val focusManager = LocalFocusManager.current
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 480.dp)
                .navigationBarsPadding()
                .imePadding()
                .padding(horizontal = 18.dp, vertical = 6.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            // Landscape keyboards can leave less than one toolbar of usable height.
            if (!WindowInsets.isImeVisible) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = if (zh) "远端文件浏览器" else "Remote Files",
                            fontSize = 16.sp,
                            fontWeight = FontWeight.Bold,
                        )
                        Text(
                            text = when (destination) {
                                null -> if (zh) "等待目录信息" else "Waiting for folder"
                                "" -> if (zh) "默认接收目录" else "Default upload folder"
                                else -> "/$remotePath"
                            },
                            color = colors.textMuted,
                            fontSize = 11.5.sp,
                            fontFamily = FontFamily.Monospace,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    fileStatusText?.let {
                        Text(
                            it,
                            modifier = Modifier.weight(1f).padding(horizontal = 6.dp),
                            color = colors.accentPrimary,
                            fontSize = 12.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        if (transfers.recent.size > 1) {
                            TextButton(onClick = {
                                showHistory = !showHistory
                                scope.launch { fileList.scrollToItem(0) }
                            }) {
                                Text(
                                    if (showHistory) {
                                        if (zh) "收起记录" else "Collapse"
                                    } else {
                                        if (zh) "全部记录 (${transfers.recent.size})" else "History (${transfers.recent.size})"
                                    },
                                )
                            }
                        }
                        OutlinedButton(
                            enabled = destination != null && canTransferFiles,
                            onClick = {
                                val target = destination ?: return@OutlinedButton
                                onRequestUpload(target)
                            },
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                        ) {
                            Icon(PrismIcons.Upload, contentDescription = null, modifier = Modifier.size(14.dp))
                            Spacer(modifier = Modifier.width(4.dp))
                            Text(if (zh) "上传" else "Upload", fontSize = 12.sp)
                        }
                        IconButton(onClick = onRefresh) {
                            Icon(
                                PrismIcons.Refresh,
                                contentDescription = if (zh) "刷新" else "Refresh",
                                tint = colors.textSecondary,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                    }
                }
            }

            // Keep a single scroll range even when the IME or transfer history fills the screen.
            LazyColumn(
                state = fileList,
                modifier = Modifier.fillMaxWidth().weight(1f),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (browserAvailable == true || remotePath.isNotEmpty()) {
                    item("folder") {
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            if (remotePath.isNotEmpty()) {
                                OutlinedButton(
                                    onClick = {
                                        val parent = remotePath.substringBeforeLast('/', "")
                                        client.fileBrowserList(parent)
                                    },
                                    contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                                ) {
                                    Text("..", fontFamily = FontFamily.Monospace)
                                }
                            }
                            OutlinedTextField(
                                value = newFolderName,
                                onValueChange = onNewFolderNameChange,
                                placeholder = { Text(if (zh) "新建目录名" else "New folder") },
                                singleLine = true,
                                modifier = Modifier.weight(1f),
                            )
                            Button(
                                enabled = browserAvailable == true && newFolderName.isNotBlank() && canTransferFiles,
                                onClick = {
                                    val name = newFolderName.trim().trim('/')
                                    if (name.isNotEmpty()) {
                                        val target = if (remotePath.isEmpty()) name else "$remotePath/$name"
                                        focusManager.clearFocus()
                                        client.fileBrowserMkdir(target)
                                        onNewFolderNameChange("")
                                    }
                                },
                                colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
                            ) {
                                Text(if (zh) "新建" else "Create", fontSize = 12.sp)
                            }
                        }
                    }
                }
                items(transfers.active, key = { "active:${it.transferId}" }) { tx ->
                    val frac = if (tx.totalBytes > 0uL) {
                        (tx.bytesTransferred.toFloat() / tx.totalBytes.toFloat()).coerceIn(0f, 1f)
                    } else {
                        0f
                    }
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.elevatedSurface)
                            .padding(horizontal = 10.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text(
                                tx.filename,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            LinearProgressIndicator(progress = { frac }, modifier = Modifier.fillMaxWidth())
                        }
                        if (tx.bytesTransferred < tx.totalBytes) {
                            TextButton(onClick = { client.cancelFileTransfer(tx.transferId) }) {
                                Text(if (zh) "取消" else "Cancel", color = colors.statusDanger, fontSize = 11.5.sp)
                            }
                        } else {
                            Text(if (zh) "校验中" else "Verifying", fontSize = 11.5.sp)
                        }
                    }
                }
                val recent = transfers.recent
                items(if (showHistory) recent else recent.take(1)) { result ->
                    if (result.status == "failed") {
                        Text(
                            "${result.filename} · ${transferFailure(result.detail, zh)}",
                            fontSize = 12.sp,
                            color = colors.statusDanger,
                            modifier = Modifier.padding(vertical = 4.dp),
                        )
                    } else {
                        val dl = File(result.detail)
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                dl.name,
                                modifier = Modifier.weight(1f),
                                fontSize = 12.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            OutlinedButton(
                                enabled = exportingPath == null,
                                onClick = { onRequestExport(dl) },
                                contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                            ) {
                                Icon(PrismIcons.Share, contentDescription = null, modifier = Modifier.size(13.dp))
                                Spacer(modifier = Modifier.width(4.dp))
                                Text(if (zh) "另存导出" else "Save Copy", fontSize = 11.5.sp)
                            }
                        }
                    }
                }
                if (browserAvailable == true && remoteEntries.isEmpty()) {
                    item("empty") {
                        Text(
                            if (zh) "此目录为空" else "This folder is empty",
                            color = colors.textMuted,
                            fontSize = 13.sp,
                            modifier = Modifier.padding(vertical = 8.dp),
                        )
                    }
                }
                items(remoteEntries, key = { "entry:${it.relPath}" }) { ent ->
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.elevatedSurface)
                            .clickable(enabled = ent.isDir) { client.fileBrowserList(ent.relPath) }
                            .padding(horizontal = 10.dp, vertical = 8.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(
                            modifier = Modifier.weight(1f),
                            horizontalArrangement = Arrangement.spacedBy(9.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Icon(
                                imageVector = if (ent.isDir) PrismIcons.Folder else PrismIcons.File,
                                contentDescription = null,
                                tint = if (ent.isDir) colors.statusDerp else colors.textSecondary,
                                modifier = Modifier.size(18.dp),
                            )
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = ent.name,
                                    color = colors.textPrimary,
                                    fontSize = 13.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                if (!ent.isDir) {
                                    Text(
                                        text = androidFileSize(ent.sizeBytes),
                                        color = colors.textMuted,
                                        fontSize = 11.sp,
                                        fontFamily = FontFamily.Monospace,
                                    )
                                }
                            }
                        }
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(2.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            if (!ent.isDir) {
                                IconButton(
                                    enabled = canTransferFiles,
                                    onClick = { client.fileBrowserDownload(ent.relPath) },
                                    modifier = Modifier.size(36.dp),
                                ) {
                                    Icon(
                                        PrismIcons.Download,
                                        contentDescription = if (zh) "下载" else "Download",
                                        tint = if (canTransferFiles) colors.accentPrimary else colors.textMuted,
                                        modifier = Modifier.size(17.dp),
                                    )
                                }
                            }
                            val armed = confirmDeletePath == ent.relPath
                            TextButton(
                                enabled = canTransferFiles,
                                onClick = {
                                    if (!armed) {
                                        confirmDeletePath = ent.relPath
                                    } else {
                                        confirmDeletePath = null
                                        client.fileBrowserDelete(ent.relPath)
                                    }
                                },
                            ) {
                                if (armed) {
                                    Text(if (zh) "确认?" else "Sure?", color = colors.statusDanger, fontSize = 11.sp)
                                } else {
                                    Icon(
                                        PrismIcons.Trash,
                                        contentDescription = if (zh) "删除" else "Delete",
                                        tint = if (canTransferFiles) colors.statusDanger else colors.textMuted,
                                        modifier = Modifier.size(16.dp),
                                    )
                                }
                            }
                        }
                    }
                }
            }
            Spacer(modifier = Modifier.height(6.dp))
        }
    }
}
