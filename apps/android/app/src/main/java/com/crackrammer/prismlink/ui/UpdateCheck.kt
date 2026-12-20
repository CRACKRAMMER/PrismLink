package com.crackrammer.prismlink.ui

import kotlinx.coroutines.CancellationException
import uniffi.prismlink_client_ffi.AndroidAppUpdateResult

internal sealed interface UpdateCheck {
    data object Idle : UpdateCheck
    data object Checking : UpdateCheck
    data class Failed(val message: String) : UpdateCheck
    data class Complete(val result: AndroidAppUpdateResult) : UpdateCheck
}

internal fun checkForUpdates(check: () -> AndroidAppUpdateResult): UpdateCheck = try {
    val result = check()
    if (result.status == "error") UpdateCheck.Failed(result.message) else UpdateCheck.Complete(result)
} catch (cancelled: CancellationException) {
    throw cancelled
} catch (_: Exception) {
    UpdateCheck.Failed("")
}

internal fun UpdateCheck.statusText(zh: Boolean, includePrerelease: Boolean): String = when (this) {
    UpdateCheck.Idle -> if (includePrerelease) {
        if (zh) "检查 GitHub 最新版本，包含预览版" else "Check GitHub, including pre-releases"
    } else {
        if (zh) "点击检查 GitHub 最新正式版" else "Check GitHub for latest release"
    }
    UpdateCheck.Checking -> if (zh) "正在从 GitHub Releases 检查更新…" else "Checking GitHub Releases…"
    is UpdateCheck.Failed -> message.ifBlank { if (zh) "检查更新失败，请重试" else "Update check failed. Try again." }
    is UpdateCheck.Complete -> when {
        result.hasUpdate -> if (zh) "发现新版本 v${result.latestVersion}" else "Update v${result.latestVersion} available"
        result.status == "up_to_date" -> if (zh) "当前已是最新版本" else "Up to date"
        else -> result.message.ifBlank { if (zh) "未获取到版本信息" else "No version information available" }
    }
}
