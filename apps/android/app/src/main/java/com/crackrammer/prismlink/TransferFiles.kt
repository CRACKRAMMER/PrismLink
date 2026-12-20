package com.crackrammer.prismlink

import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.nio.file.Files

/** A separate directory preserves the display name even when two uploads have the same name. */
internal fun stageUpload(cache: File, displayName: String, open: () -> InputStream?): File {
    val name = displayName.replace(Regex("[^A-Za-z0-9._\\-\\u4e00-\\u9fff]"), "_")
        .takeUnless { it.isBlank() || it == "." || it == ".." } ?: "upload"
    val dir = Files.createTempDirectory(cache.toPath(), "upload-").toFile()
    val file = File(dir, name)
    try {
        checkNotNull(open()).use { input -> file.outputStream().use { input.copyTo(it) } }
        return file
    } catch (e: Exception) {
        removeUpload(file)
        throw e
    }
}

internal fun removeUpload(file: File) {
    file.delete()
    file.parentFile?.delete()
}

internal fun exportDownload(source: File, open: () -> OutputStream?) {
    source.inputStream().use { input ->
        checkNotNull(open()).use { output -> input.copyTo(output) }
    }
}
