package com.polaris2.app.vpn

import java.io.Closeable
import java.util.concurrent.CountDownLatch
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import org.junit.Assert.*
import org.junit.Test

class NativeTunOwnerTest {
    private class Receipt(override val ownerId: String) : NativeTunReceipt {
        var committed = false
        override fun published() = committed
    }
    private class Descriptor(val number: Int) : Closeable {
        var closes = 0
        var failClose = false
        override fun close() { closes++; check(!failClose) { "close failed" } }
    }
    private class Harness {
        var revoked = false
        var owns = true
        var unknown = 0
        var failEstablish = false
        var nextEstablish: (() -> Unit)? = null
        val settings = mutableListOf<String>()
        val descriptors = mutableListOf<Descriptor>()
        private fun establish(name: String): Descriptor {
            settings.add(name)
            nextEstablish?.also { nextEstablish = null }?.invoke()
            check(!failEstablish) { "establish failed" }
            return Descriptor(descriptors.size + 10).also(descriptors::add)
        }
        val owner = NativeTunOwner<String, Descriptor>(
            current = { check(owns && !revoked) }, stillOwner = { check(owns) },
            establish = { name, beforeSystemCall ->
                beforeSystemCall()
                establish(name)
            },
            fd = { it.number }, scope = { scope(it) }, onUnknown = { unknown++ },
        )
        fun committed(name: String = "old"): Pair<NativeTunSession, Receipt> {
            val receipt = Receipt(name)
            val session = owner.newSession(name, null, receipt)
            session.prepare(); session.validate(); receipt.committed = true
            return session to receipt
        }
    }
    companion object {
        private fun scope(name: String) = TunScope(true, listOf(name), emptyList(), emptyList(), emptyList(), emptyList(), emptyList())
    }

    @Test fun preparePublicationRetirementUseActualOriginalsAndExactGraph() {
        val h = Harness()
        val (old, oldReceipt) = h.committed()
        val receipt = Receipt("new")
        oldReceipt.committed = false // Real Core suspends/join-closes the previous physical first.
        val next = h.owner.newSession("new", old, receipt)
        assertEquals(listOf("old"), h.settings) // allocation has no establish effect
        assertTrue(runCatching { h.owner.newSession("foreign", null, Receipt("foreign")) }.isFailure)
        next.prepare()
        assertEquals(11, next.fileDescriptor())
        assertEquals(null, h.owner.currentScope()) // Neither physical is currently published.
        next.validate(); receipt.committed = true
        assertEquals(scope("new"), h.owner.currentScope())
        old.retire(); old.retire()
        assertEquals(1, h.descriptors[0].closes)
        assertEquals(0, h.descriptors[1].closes)
        h.revoked = true // Stop fences admission, exact native Retire remains callable after join.
        assertTrue(runCatching { next.validate() }.isFailure)
        receipt.committed = false
        next.retire(); h.owner.close()
        assertEquals(1, h.descriptors[1].closes)
    }

    @Test fun abortReestablishesOldSettingsAndReturnsItsNewDescriptor() {
        val h = Harness()
        val (old, oldReceipt) = h.committed()
        oldReceipt.committed = false
        val candidate = h.owner.newSession("new", old, Receipt("new"))
        candidate.prepare(); candidate.abort(); candidate.abort()
        assertEquals(listOf("old", "new", "old"), h.settings)
        assertFalse(oldReceipt.published())
        assertEquals(null, h.owner.currentScope())
        old.validate() // Real libbox rebuild validates the restored exact owner before re-publication.
        assertEquals(12, old.fileDescriptor()) // Core rebuild must consume this fd, never stale old fd.
        assertEquals(1, h.descriptors[0].closes)
        assertEquals(1, h.descriptors[1].closes)
        assertEquals(0, h.descriptors[2].closes)
        oldReceipt.committed = true // Original Core publication participant reopens the rebuilt physical.
        assertEquals(scope("old"), h.owner.currentScope())
    }

    @Test fun routeHandoverRetainsTheOwnerAndJoinsAnOpenerOnAnotherThread() {
        val h = Harness()
        val (original, receipt) = h.committed()
        assertTrue(h.owner.updatePublishedRoutes({ "target" }) { ownerId, open ->
            assertEquals(original.ownerId, ownerId)
            assertEquals(null, h.owner.currentScope())
            val callback = FutureTask { open(false) }
            Thread(callback).apply { isDaemon = true; start() }
            assertEquals(11, callback.get(2, TimeUnit.SECONDS))
            assertEquals(listOf(0, 0), h.descriptors.map { it.closes })
            true
        })
        assertEquals(11, original.fileDescriptor())
        assertTrue(receipt.published())
        assertEquals(scope("target"), h.owner.currentScope())
        assertEquals(listOf(1, 0), h.descriptors.map { it.closes })
        assertTrue(h.owner.updatePublishedRoutes({ null }) { _, _ -> error("unchanged routes opened an interface") })
    }

    @Test fun routeHandoverDistinguishesUnchangedCompensatedAndUnknownInterfaces() {
        val h = Harness()
        val (original, _) = h.committed()
        assertFalse(h.owner.updatePublishedRoutes({ "target" }, { error("queued handover expired") }) { _, open ->
            assertTrue(runCatching { open(false) }.isFailure)
            assertEquals(10, open(true))
            false
        })
        assertEquals(10, original.fileDescriptor())
        assertEquals(listOf("old"), h.settings)
        assertEquals(listOf(0), h.descriptors.map { it.closes })
        assertEquals(scope("old"), h.owner.currentScope())
        assertEquals(0, h.unknown)
        h.nextEstablish = { error("Binder threw after touching the interface") }
        assertFalse(h.owner.updatePublishedRoutes({ "target" }) { _, open ->
            assertTrue(runCatching { open(false) }.isFailure)
            assertEquals(11, open(true))
            false
        })
        assertEquals(listOf("old", "target", "old"), h.settings)
        assertEquals(11, original.fileDescriptor())
        assertEquals(scope("old"), h.owner.currentScope())
        assertEquals(listOf(1, 0), h.descriptors.map { it.closes })
        assertFalse(h.owner.updatePublishedRoutes({ "target" }) { _, open ->
            assertEquals(12, open(false))
            assertEquals(13, open(true))
            false
        })
        assertEquals(13, original.fileDescriptor())
        assertEquals(listOf(1, 1, 1, 0), h.descriptors.map { it.closes })
        val unconfirmed = runCatching {
            h.owner.updatePublishedRoutes({ "target" }) { _, open ->
                assertEquals(14, open(false))
                h.failEstablish = true
                val _ = open(true)
                false
            }
        }.exceptionOrNull()
        assertTrue(unconfirmed is NativeTunRouteUnconfirmed)
        assertEquals(null, h.owner.currentScope())
        assertEquals(1, h.unknown)
        assertEquals(listOf(1, 1, 1, 0, 0), h.descriptors.map { it.closes })
        assertTrue(runCatching { h.owner.close() }.isFailure) // Core has not joined or retired the route owner.
        h.owns = false
        assertTrue(runCatching { original.retire() }.isFailure)
        assertEquals(listOf(1, 1, 1, 0, 0), h.descriptors.map { it.closes })
        h.owns = true
        h.revoked = true
        original.retire(); original.retire()
        h.owner.close()
        assertEquals(listOf(1, 1, 1, 1, 1), h.descriptors.map { it.closes })
    }

    @Test fun failedEstablishStillRequiresOldSettingsRestoration() {
        val h = Harness()
        val (old, oldReceipt) = h.committed()
        oldReceipt.committed = false
        val candidate = h.owner.newSession("new", old, Receipt("new"))
        h.failEstablish = true
        assertTrue(runCatching { candidate.prepare() }.isFailure)
        h.failEstablish = false
        candidate.abort()
        assertEquals(listOf("old", "new", "old"), h.settings)
        assertEquals(11, old.fileDescriptor())
        assertEquals(0, h.unknown)
    }

    @Test fun restorationFailureQuarantinesOriginalOwnerAndAllNewWork() {
        val h = Harness()
        val (old, oldReceipt) = h.committed()
        oldReceipt.committed = false
        val candidate = h.owner.newSession("new", old, Receipt("new"))
        candidate.prepare(); h.failEstablish = true
        assertTrue(runCatching { candidate.abort() }.isFailure)
        assertEquals(1, h.unknown)
        assertTrue(runCatching { candidate.abort() }.isFailure)
        assertTrue(runCatching { old.fileDescriptor() }.isFailure)
        assertTrue(runCatching { h.owner.newSession("later", old, Receipt("later")) }.isFailure)
        assertTrue(runCatching { h.owner.close() }.isFailure)
        assertEquals(listOf(0, 0), h.descriptors.map { it.closes })
    }

    @Test fun stopDuringEstablishRejectsLateResultAndCannotClaimOldSettingsRestored() {
        val h = Harness()
        val (old, oldReceipt) = h.committed()
        oldReceipt.committed = false
        val candidate = h.owner.newSession("new", old, Receipt("new"))
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val finished = CountDownLatch(1)
        var failed = false
        h.nextEstablish = { entered.countDown(); check(release.await(2, TimeUnit.SECONDS)) }
        Thread { failed = runCatching { candidate.prepare() }.isFailure; finished.countDown() }.start()
        assertTrue(entered.await(2, TimeUnit.SECONDS))
        h.revoked = true
        assertEquals(0, h.descriptors[0].closes)
        release.countDown(); assertTrue(finished.await(2, TimeUnit.SECONDS)); assertTrue(failed)
        assertTrue(runCatching { candidate.validate() }.isFailure)
        // Core has joined candidate readers before Abort. Revoked means old settings cannot be restored.
        assertTrue(runCatching { candidate.abort() }.isFailure)
        assertEquals(1, h.unknown)
        assertTrue(runCatching { h.owner.close() }.isFailure)
        assertEquals(listOf(0, 0), h.descriptors.map { it.closes })
    }

    @Test fun retireFailureCannotBeRetriedIntoFalseCleanupSuccess() {
        val h = Harness()
        val (old, oldReceipt) = h.committed()
        oldReceipt.committed = false
        h.descriptors[0].failClose = true
        assertTrue(runCatching { old.retire() }.isFailure)
        h.descriptors[0].failClose = false
        assertTrue(runCatching { old.retire() }.isFailure)
        assertTrue(runCatching { h.owner.close() }.isFailure)
        assertEquals(1, h.descriptors[0].closes)
        assertEquals(1, h.unknown)
    }

    @Test fun exactAttemptKeepsGraphCustodyThroughRevokeAndRejectsLegacyReplacement() {
        val attempt = MainKernelAttempt<Any>()
        val registry = MainKernelAttemptLedger()
        assertTrue(registry.claim(attempt))
        var closes = 0
        var scopeReads = 0
        val custody = Closeable { closes++ }
        registry.bindTunOwner(attempt, custody) { scopeReads++; scope("actual") }
        assertEquals(scope("actual"), attempt.currentTunScope())
        assertTrue(runCatching { registry.installTun(attempt, Closeable { }, scope("foreign")) }.isFailure)
        val detached = attempt.revokeAndDetachTun()
        assertSame(custody, detached)
        assertEquals(null, attempt.currentTunScope())
        assertEquals(1, scopeReads)
        assertEquals(0, closes) // Native join precedes the Stop job's terminal original-FD close.
        attempt.publish(Any())
        attempt.closeOnce { detached?.close() }
        assertEquals(null, attempt.closed.get(2, TimeUnit.SECONDS))
        assertEquals(1, closes)
        assertTrue(registry.completeAfterClose(attempt) { })
    }

    @Test fun unpreparedAbortHasNoSettingsEffectAndInitialAbortClosesItsOwnOriginal() {
        val h = Harness()
        val abandoned = h.owner.newSession("never", null, Receipt("never"))
        abandoned.abort(); assertTrue(h.settings.isEmpty())
        val candidate = h.owner.newSession("initial", null, Receipt("initial"))
        candidate.prepare(); candidate.abort()
        assertEquals(listOf("initial"), h.settings)
        assertEquals(1, h.descriptors.single().closes)
        assertEquals(null, h.owner.currentScope())
    }
}
