package com.polaris2.app

import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class BackupPickerCustodyTest {
    private val reply = object : BackupPickerReply {
        override fun resolve(file: String?, displayName: String?) = error("fixture must not touch a picker")
        override fun reject(message: String) = error("fixture must not touch a picker")
    }

    @Test fun firstResultOwnsTheSlotUntilItsMetadataIsReady() {
        val custody = BackupPickerCustody()
        val request = checkNotNull(custody.begin(reply, save = false))
        assertSame(request, custody.claimResult())
        assertNull(custody.claimResult())
        assertNull(custody.begin(reply, save = true))
        assertTrue(custody.retire(request))
        assertFalse(custody.retire(request))
        assertNull(custody.claimResult())
    }

    @Test fun abandonedCompletionCannotRetireOrSendToTheNewRequest() {
        val custody = BackupPickerCustody()
        val first = checkNotNull(custody.begin(reply, save = false))
        assertSame(first, custody.claimResult())
        assertSame(first, custody.abandon())
        assertNull(custody.abandon())
        val next = checkNotNull(custody.begin(reply, save = true))
        assertFalse(custody.retire(first))
        assertSame(next, custody.claimResult())
        assertTrue(custody.retire(next))
    }

    @Test fun failedLaunchReleasesItsSlotBeforeReportingBack() {
        val custody = BackupPickerCustody()
        val failed = checkNotNull(custody.begin(reply, save = false))
        assertTrue(custody.retire(failed))
        val retried = checkNotNull(custody.begin(reply, save = false))
        assertFalse(custody.retire(failed))
        assertSame(retried, custody.claimResult())
    }

    @Test fun taildropSelectionKeepsTheSharedSlotUntilTheWholeResultIsReady() {
        val multiple = object : PickedDocumentsReply {
            override val limit = 3
            override fun resolveMany(files: List<PickedDocument>) =
                error("fixture must not touch a picker")
            override fun tooManyFiles() = error("fixture must not touch a picker")
            override fun reject(message: String) = error("fixture must not touch a picker")
        }
        val custody = BackupPickerCustody()
        val selection = checkNotNull(custody.begin(multiple, save = false))
        assertSame(selection, custody.claimResult())
        assertNull(custody.begin(reply, save = true))
        assertTrue(custody.retire(selection))
        val save = checkNotNull(custody.begin(reply, save = true))
        assertFalse(custody.retire(selection))
        assertSame(save, custody.claimResult())
    }
}
