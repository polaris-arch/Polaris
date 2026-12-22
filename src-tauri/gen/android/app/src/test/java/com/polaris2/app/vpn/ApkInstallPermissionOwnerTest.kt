package com.polaris2.app.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ApkInstallPermissionOwnerTest {
    private data class Reply(val owner: Any, val granted: Boolean?, val reason: String?)

    private class Harness {
        var epoch = 1000L
        var elapsed = 100L
        var resumed = true
        var granted = false
        var opens = true
        var readAdvance = 0L
        var readFailure = false
        var settingsFailure = false
        var queries = 0
        val launched = mutableListOf<Any>()
        val posted = mutableListOf<Runnable>()
        val delayed = linkedMapOf<Runnable, Long>()
        val replies = mutableListOf<Reply>()
        val owner = ApkInstallPermissionOwner(
            isResumed = { resumed },
            currentTimeMillis = { epoch },
            elapsedRealtime = { elapsed },
            hasPermission = {
                queries++
                if (readFailure) error("permission denied by provider")
                elapsed += readAdvance
                granted
            },
            openSettings = { request: Any ->
                if (settingsFailure) error("settings not available")
                launched += request
                opens
            },
            post = { posted += it },
            postDelayed = { task, delay -> delayed[task] = delay },
            remove = { delayed.remove(it) },
            resolve = { request, value, reason -> replies += Reply(request, value, reason) },
            reject = { request, reason -> replies += Reply(request, null, reason) },
        )

        fun request(request: Any = Any(), deadline: Long = epoch + 90, competing: Boolean = false): Any {
            owner.request(request, deadline, competing)
            return request
        }

        fun runPosted() {
            val batch = posted.toList()
            posted.clear()
            batch.forEach(Runnable::run)
        }
    }

    @Test fun alreadyGrantedIsRereadAndNeverLaunchesSettings() {
        val h = Harness().apply { granted = true }
        val request = h.request()
        assertEquals(listOf(Reply(request, true, null)), h.replies)
        assertEquals(2, h.queries)
        assertTrue(h.launched.isEmpty())
        assertTrue(h.delayed.isEmpty())
    }

    @Test fun rejectsExpiredInactiveAndCompetingRequestsBeforeSettings() {
        val h = Harness()
        h.request(deadline = 1000)
        h.resumed = false
        h.request()
        h.resumed = true
        h.request(competing = true)
        assertEquals(3, h.replies.count { it.granted == null })
        assertEquals(0, h.queries)
        assertTrue(h.launched.isEmpty())
    }

    @Test fun earlyResultAndInitialResumeNeverReplaceTheCurrentPermissionRead() {
        val h = Harness()
        val request = h.request()
        h.owner.onResume()
        h.runPosted()
        h.resumed = false
        h.owner.onActivityResult(request)
        assertTrue(h.replies.isEmpty())
        h.owner.onPause()
        h.owner.onResume()
        h.resumed = true
        h.granted = true
        h.runPosted()
        h.owner.onActivityResult(request)
        assertEquals(listOf(Reply(request, true, null)), h.replies)
        assertEquals(listOf(request), h.launched)
        assertTrue(h.delayed.isEmpty())
    }

    @Test fun resultDenialAndMissingSettingsKeepSeparateReasonCodes() {
        val h = Harness()
        val denied = h.request()
        h.owner.onActivityResult(denied)
        h.opens = false
        val unavailable = h.request()
        assertEquals(
            listOf(
                Reply(denied, false, "unknown-sources-denied"),
                Reply(unavailable, false, "unknown-sources-settings-unavailable"),
            ),
            h.replies,
        )
        assertFalse(h.owner.busy())
    }

    @Test fun timeoutAndDestroyCannotResolveTheNextRequestsReceipt() {
        val h = Harness()
        val old = h.request()
        val unrelated = h.delayed.keys.single()
        h.elapsed += 90
        unrelated.run()
        val middle = h.request()
        h.owner.onDestroy()
        val next = h.request()
        h.owner.onActivityResult(old)
        h.owner.onActivityResult(middle)
        unrelated.run()
        assertEquals(listOf(old, middle), h.replies.map { it.owner })
        assertTrue(h.replies.all { it.granted == null })
        h.granted = true
        h.owner.onActivityResult(next)
        assertEquals(Reply(next, true, null), h.replies.last())
    }

    @Test fun permissionObservationMustFinishBeforeDeadline() {
        val h = Harness()
        val request = h.request()
        h.granted = true
        h.readAdvance = 90
        h.owner.onActivityResult(request)
        assertEquals(request, h.replies.single().owner)
        assertEquals(null, h.replies.single().granted)
        assertFalse(h.owner.busy())
    }

    @Test fun androidAdapterErrorsRejectOnceAndReleaseTheGate() {
        val h = Harness().apply { settingsFailure = true }
        val outside = h.request()
        h.owner.onActivityResult(outside)
        assertFalse(h.owner.busy())
        h.settingsFailure = false
        val read = h.request()
        h.readFailure = true
        h.owner.onActivityResult(read)
        h.owner.onActivityResult(read)
        assertEquals(listOf(outside, read), h.replies.map { it.owner })
        assertTrue(h.replies.all { it.granted == null })
        assertFalse(h.owner.busy())
    }

    @Test fun permissionWaitAndInstallerHandoffShareOneForegroundGate() {
        val h = Harness()
        val request = h.request()
        assertFalse(h.owner.beginInstall())
        h.owner.onActivityResult(request)
        assertTrue(h.owner.beginInstall())
        h.owner.finishInstall(true)
        h.owner.onResume()
        h.runPosted()
        assertFalse(h.owner.beginInstall())
        h.owner.onPause()
        h.owner.onResume()
        h.runPosted()
        assertTrue(h.owner.beginInstall())
        h.owner.finishInstall(false)
        assertFalse(h.owner.busy())
        assertEquals(1, h.launched.size)
    }
}
