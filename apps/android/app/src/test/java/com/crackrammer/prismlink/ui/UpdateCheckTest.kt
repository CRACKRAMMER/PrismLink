package com.crackrammer.prismlink.ui

import kotlinx.coroutines.CancellationException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.prismlink_client_ffi.AndroidAppUpdateResult

class UpdateCheckTest {
    private val release = AndroidAppUpdateResult(
        currentVersion = "1", latestVersion = "2", hasUpdate = true, status = "available", message = "",
        releaseName = "", releaseNotes = "", releaseUrl = "", assetName = "", assetUrl = "",
        assetSize = 0uL, assetSha256 = "", checkedAt = "",
    )

    @Test
    fun failedRetryCannotExposeAPreviousDownload() {
        val success = checkForUpdates { release }
        assertTrue(success is UpdateCheck.Complete)
        assertEquals("发现新版本 v2", success.statusText(zh = true, includePrerelease = false))
        val failure = checkForUpdates { error("offline") }
        assertTrue(failure is UpdateCheck.Failed)
        assertTrue(failure.statusText(zh = false, includePrerelease = false).contains("Try again"))
    }

    @Test
    fun serviceErrorTakesPrecedenceOverUpdateMetadata() {
        val failure = checkForUpdates { release.copy(status = "error", message = "Try later") }
        assertEquals(UpdateCheck.Failed("Try later"), failure)
    }

    @Test
    fun previewIdleTextDescribesSelectedChannel() {
        assertTrue(UpdateCheck.Idle.statusText(zh = true, includePrerelease = false).contains("正式版"))
        assertTrue(UpdateCheck.Idle.statusText(zh = true, includePrerelease = true).contains("预览版"))
    }

    @Test(expected = CancellationException::class)
    fun cancellationIsNotAServiceError() {
        checkForUpdates { throw CancellationException() }
    }
}
