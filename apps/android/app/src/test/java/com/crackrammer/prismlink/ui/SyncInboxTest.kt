package com.crackrammer.prismlink.ui

import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.nio.file.Files

class SyncInboxTest {
    @get:Rule val temp = TemporaryFolder()

    @Test fun acceptedFilesIncludeOneSubfolderButNoLinksOrPartialTransfers() {
        val root = temp.newFolder("received_files")
        val sub = root.resolve("Inbox").apply { mkdir() }
        val local = root.resolve("example.txt").apply { writeText("sample") }
        val nested = sub.resolve("nested.txt").apply { writeText("example") }
        sub.resolve("incomplete.part").writeText("partial")
        Files.createSymbolicLink(root.resolve("link").toPath(), local.toPath())
        Files.createSymbolicLink(sub.resolve("other").toPath(), temp.root.toPath())
        assertEquals(setOf(local, nested), receivedEntries(root).toSet())
    }
}
