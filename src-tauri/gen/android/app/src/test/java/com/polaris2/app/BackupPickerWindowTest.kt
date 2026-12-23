package com.polaris2.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test

class BackupPickerWindowTest {
    private class Reply : BackupPickerReply {
        val errors = mutableListOf<String>()

        override fun resolve(file: String?, displayName: String?) =
            error("window admission must not deliver picker results")

        override fun reject(message: String) {
            errors += message
        }
    }

    @Test fun windowDoesNotTransferAnIntentOrCacheAPreviousLauncher() {
        val launched = mutableListOf<Pair<String?, BackupPickerReply>>()
        val launcher: (String?, BackupPickerReply) -> Unit = { name, reply -> launched.add(name to reply) }
        var current: ((String?, BackupPickerReply) -> Unit)? = launcher
        val window = BackupPickerWindow { current }
        val read = Reply()
        val stale = Reply()
        val write = Reply()

        window.pickBackupFile(null, read)
        current = null
        window.pickBackupFile("must-not-open.json", stale)
        current = launcher
        window.pickBackupFile("export.json", write)

        assertEquals(listOf(null, "export.json"), launched.map { it.first })
        assertSame(read, launched[0].second)
        assertSame(write, launched[1].second)
        assertEquals(emptyList<String>(), read.errors)
        assertEquals(emptyList<String>(), write.errors)
        assertEquals(listOf("The backup picker needs an active Polaris window"), stale.errors)
    }
}
