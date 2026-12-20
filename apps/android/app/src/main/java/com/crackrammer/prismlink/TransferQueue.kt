package com.crackrammer.prismlink

import androidx.compose.runtime.mutableStateListOf
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.prismlink_client_ffi.AndroidFileBrowserResponse
import uniffi.prismlink_client_ffi.AndroidFileTransferEvent
import uniffi.prismlink_client_ffi.AndroidSessionPermissions

internal fun AndroidSessionPermissions.canTransferFiles(isController: Boolean): Boolean =
    isController && !viewOnly && allowFileTransfer

/** Keep prompts FIFO and update progress in place, including when transfers overlap. */
internal class TransferQueue {
    private val offers = mutableStateListOf<AndroidFileTransferEvent>()
    private val transfers = mutableStateListOf<AndroidFileTransferEvent>()
    private val results = mutableStateListOf<AndroidFileTransferEvent>()
    val recent: List<AndroidFileTransferEvent> get() = results
    val pending get() = offers.firstOrNull()
    val active: List<AndroidFileTransferEvent> get() = transfers

    fun dismiss(id: ULong) {
        offers.removeAll { it.transferId == id }
    }

    fun resetSession() {
        offers.clear()
        transfers.clear()
    }

    fun applyEvent(event: AndroidFileTransferEvent) {
        if (event.status == "pending") {
            if (offers.none { it.transferId == event.transferId }) offers.add(event)
            return
        }
        if (event.status == "failed" ||
            (event.status == "completed" && event.direction == "download" && event.detail.isNotBlank())
        ) {
            results.add(0, event)
            if (results.size > 512) results.removeAt(results.lastIndex)
        }
        dismiss(event.transferId)
        val index = transfers.indexOfFirst { it.transferId == event.transferId }
        if (event.status == "active") {
            if (index < 0) transfers.add(event) else transfers[index] = event
        } else if (index >= 0) {
            transfers.removeAt(index)
        }
    }
}

internal fun transferFailure(reason: String, zh: Boolean): String = when (reason) {
    "cancelled by client" -> if (zh) "已取消" else "Cancelled"
    "declined by user" -> if (zh) "已拒收" else "Declined"
    "file offer expired" -> if (zh) "接收邀请已过期" else "Offer expired"
    "source file unavailable" -> if (zh) "源文件不可用" else "Source file unavailable"
    "source file size changed" -> if (zh) "源文件大小已改变，请重试" else "Source file changed. Try again."
    "remote file browser disabled by host policy" -> if (zh) "被控端已关闭文件浏览" else "Remote file browsing is disabled"
    "file transfer disabled by client settings" -> if (zh) "本机已关闭文件传输" else "File transfer is disabled on this device"
    "file transfer disabled by host permissions" -> if (zh) "被控端已关闭文件传输" else "The host disabled file transfer"
    "session disconnected" -> if (zh) "会话已断开" else "Session disconnected"
    "download timed out" -> if (zh) "下载超时，请重试" else "Download timed out. Try again."
    "folder exceeds 512 files" -> if (zh) "文件夹超过 512 个文件，请分批传输" else "Send up to 512 files at a time."
    "directory contains no downloadable regular files" -> if (zh) "文件夹内没有可下载的文件" else "No files to download"
    else -> reason
}

// A pending directory response must never redirect an upload to the default inbox.
internal fun uploadDestination(path: String, browserAvailable: Boolean?): String? = when {
    browserAvailable == null -> null
    browserAvailable || path.isNotBlank() -> "@browse:$path"
    else -> ""
}

internal fun androidFileSize(bytes: ULong): String =
    if (bytes < 1024uL) "$bytes B" else "${bytes / 1024uL} KiB"

/**
 * DocumentsUI can outlive the connection. Require a reply from the current session
 * before handing the staged file to it. Only directory reads may be retried.
 * All calls run on the main dispatcher.
 */
internal class UploadChecks {
    private val pending = mutableMapOf<ULong, CompletableDeferred<AndroidFileBrowserResponse?>>()

    fun consume(response: AndroidFileBrowserResponse): Boolean {
        if (response.op != "list") return false
        val check = pending.remove(response.requestId) ?: return false
        check.complete(response)
        return true
    }

    fun disconnect() {
        val checks = pending.values.toList()
        pending.clear()
        checks.forEach { it.complete(null) }
    }

    suspend fun ready(
        target: String,
        connected: () -> Boolean,
        list: (String) -> ULong,
    ): Boolean = withTimeoutOrNull(30_000L) {
        val path = target.removePrefix("@browse:")
        var reply: AndroidFileBrowserResponse? = null
        while (reply == null) {
            while (!connected()) delay(100)
            val id = list(path)
            if (id == 0uL) return@withTimeoutOrNull false
            val check = CompletableDeferred<AndroidFileBrowserResponse?>()
            pending[id] = check
            try {
                reply = check.await()
            } finally {
                pending.remove(id, check)
            }
        }
        connected() && if (target.isEmpty()) {
            !reply.ok && reply.error == "remote file browser disabled by host policy"
        } else {
            reply.ok && reply.currentPath == path
        }
    } ?: false
}
