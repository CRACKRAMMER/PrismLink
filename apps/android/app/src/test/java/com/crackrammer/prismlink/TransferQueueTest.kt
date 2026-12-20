package com.crackrammer.prismlink

import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import uniffi.prismlink_client_ffi.AndroidFileBrowserResponse
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.prismlink_client_ffi.AndroidFileTransferEvent

class TransferQueueTest {
    @Test
    fun transferFailuresIdentifyWhichSideDisabledFiles() {
        assertEquals("被控端已关闭文件传输", transferFailure("file transfer disabled by host permissions", true))
        assertEquals("本机已关闭文件传输", transferFailure("file transfer disabled by client settings", true))
    }

    @Test
    fun filePermissionIsIndependentOfKeyboardAndMouse() {
        val permissions = uniffi.prismlink_client_ffi.AndroidSessionPermissions(
            allowKeyboardMouse = false, allowGamepad = false, allowClipboard = false,
            allowFileTransfer = true, allowRemotePower = false, viewOnly = false,
        )
        assertEquals(true, permissions.canTransferFiles(true))
        assertEquals(false, permissions.canTransferFiles(false))
        assertEquals(false, permissions.copy(viewOnly = true).canTransferFiles(true))
        assertEquals(false, permissions.copy(allowFileTransfer = false).canTransferFiles(true))
    }

    private fun reply(id: ULong, path: String = "docs", error: String = "") =
        AndroidFileBrowserResponse(id, "list", error.isEmpty(), path, "", error, emptyList())

    @Test
    fun pickerReturnsToDisconnectedSessionAndChecksAgainBeforeUpload() = runBlocking {
        val checks = UploadChecks()
        var requests = 0
        val ready = async(start = CoroutineStart.UNDISPATCHED) {
            checks.ready("@browse:docs", { true }) { path ->
                assertEquals("docs", path)
                (++requests).toULong()
            }
        }
        assertEquals(false, checks.consume(reply(3uL)))
        checks.disconnect()
        yield()
        assertEquals(2, requests)
        assertEquals(false, checks.consume(reply(1uL)))
        assertEquals(true, checks.consume(reply(2uL)))
        assertEquals(true, ready.await())
        assertEquals(false, checks.consume(reply(2uL)))
    }

    @Test
    fun pickerNeverSwitchesFoldersOrFallsBackWithoutConsent() = runBlocking {
        suspend fun allowed(target: String, response: AndroidFileBrowserResponse): Boolean {
            val checks = UploadChecks()
            val ready = async(start = CoroutineStart.UNDISPATCHED) {
                checks.ready(target, { true }) { 1uL }
            }
            assertEquals(true, checks.consume(response))
            return ready.await()
        }
        val disabled = reply(1uL, "", "remote file browser disabled by host policy")
        assertEquals(false, allowed("@browse:docs", reply(1uL, "other")))
        assertEquals(false, allowed("@browse:", disabled))
        assertEquals(false, allowed("", reply(1uL, "")))
        assertEquals(true, allowed("", disabled))
        assertEquals(true, allowed("@browse:", reply(1uL, "")))
    }

    private fun event(id: ULong, state: String, progress: ULong = 0uL) =
        AndroidFileTransferEvent(id, "download", "file-$id", progress, 100uL, state, "")

    @Test
    fun concurrentOffersStayOrderedAndExpireIndividually() {
        val queue = TransferQueue()
        for (id in listOf(1uL, 2uL, 1uL, 3uL)) queue.applyEvent(event(id, "pending"))
        assertEquals(1uL, queue.pending?.transferId)
        queue.applyEvent(event(2uL, "failed"))
        queue.dismiss(1uL)
        assertEquals(3uL, queue.pending?.transferId)
        queue.applyEvent(event(3uL, "failed"))
        assertNull(queue.pending)
    }

    @Test
    fun completionAndCancellationOnlyRemoveMatchingTransfers() {
        val queue = TransferQueue()
        queue.applyEvent(event(1uL, "pending"))
        queue.applyEvent(event(1uL, "active"))
        assertNull(queue.pending)
        queue.applyEvent(event(2uL, "active"))
        queue.applyEvent(event(1uL, "active", 32uL))
        queue.applyEvent(event(2uL, "completed"))
        assertEquals(32uL, queue.active.single().bytesTransferred)
        queue.applyEvent(event(1uL, "failed"))
        assertEquals(0, queue.active.size)
        assertEquals("已取消", transferFailure("cancelled by client", true))
        assertEquals("Offer expired", transferFailure("file offer expired", false))
    }

    @Test
    fun pendingFolderDoesNotFallBackToDefaultInbox() {
        assertNull(uploadDestination("", null))
        assertNull(uploadDestination("docs", null))
    }

    @Test
    fun smallFileSizesRemainDistinct() {
        assertEquals("0 B", androidFileSize(0uL))
        assertEquals("19 B", androidFileSize(19uL))
        assertEquals("1023 B", androidFileSize(1023uL))
        assertEquals("1 KiB", androidFileSize(1024uL))
    }

    @Test
    fun uploadDestinationUsesDefaultOnlyOutsideTheBrowser() {
        assertEquals("", uploadDestination("", false))
        assertEquals("@browse:", uploadDestination("", true))
        assertEquals("@browse:docs", uploadDestination("docs", true))
        assertEquals("@browse:docs", uploadDestination("docs", false))
    }

    @Test
    fun sameNameUploadsKeepTheirOwnBytesAndNullStreamsFail() {
        val cache = java.nio.file.Files.createTempDirectory("transfer-test").toFile()
        try {
            val first = stageUpload(cache, "test file.txt") { "first".byteInputStream() }
            val second = stageUpload(cache, "test_file.txt") { "second".byteInputStream() }
            assertEquals(first.name, second.name)
            assertEquals("first", first.readText())
            assertEquals("second", second.readText())
            removeUpload(first)
            assertEquals("second", second.readText())
            org.junit.Assert.assertTrue(runCatching { stageUpload(cache, "empty") { null } }.isFailure)
            org.junit.Assert.assertTrue(runCatching { exportDownload(second) { null } }.isFailure)
            removeUpload(second)
            assertEquals(0, cache.listFiles()!!.size)
        } finally {
            cache.deleteRecursively()
        }
    }

    @Test
    fun laterProgressAndCompletionKeepFailuresAndEarlierExports() {
        val queue = TransferQueue()
        val cache = java.nio.file.Files.createTempDirectory("export-test").toFile()
        try {
            val a = java.io.File(cache, "a").apply { writeText("first") }
            val b = java.io.File(cache, "b").apply { writeText("second") }
            queue.applyEvent(event(1uL, "completed").copy(detail = a.absolutePath))
            val source = java.io.File(queue.recent.single().detail)
            queue.applyEvent(event(2uL, "failed"))
            queue.applyEvent(event(3uL, "active"))
            queue.applyEvent(event(3uL, "completed").copy(detail = b.absolutePath))
            val output = java.io.ByteArrayOutputStream()
            exportDownload(source) { output }
            assertEquals("first", output.toString("UTF-8"))
            assertEquals(listOf(3uL, 2uL, 1uL), queue.recent.map { it.transferId })
            queue.applyEvent(event(4uL, "pending"))
            queue.applyEvent(event(5uL, "active"))
            queue.resetSession()
            assertNull(queue.pending)
            assertEquals(0, queue.active.size)
            assertEquals(3, queue.recent.size)
        } finally {
            cache.deleteRecursively()
        }
    }
}
