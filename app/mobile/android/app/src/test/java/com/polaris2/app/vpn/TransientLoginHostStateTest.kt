package com.polaris2.app.vpn

import java.io.File
import java.nio.file.Files
import java.util.concurrent.CountDownLatch
import java.util.concurrent.CancellationException
import java.util.concurrent.Executor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class TransientLoginHostStateTest {
    @get:Rule val temporary = TemporaryFolder()
    private fun await(latch: CountDownLatch) = assertTrue(latch.await(2, TimeUnit.SECONDS))

    @Test fun productionCacheMatchesOnlyTheOriginalAttempt() {
        val root = temporary.newFolder("app-data")
        val config = File(root, "polaris").apply { check(mkdir()) }
        val id = "tailscale-login-node_1-3"
        val original = File(config, "$id.cache.db").apply { check(createNewFile()) }
        val other = File(config, "tailscale-login-node_1-4.cache.db").apply { check(createNewFile()) }
        val wrongDirectory = temporary.newFile(original.name)
        val nonExactAlias = File(config, "../polaris/${original.name}")
        assertEquals(original.canonicalFile, TransientLoginHost.requireAttemptCache(root, id, original.path))
        assertEquals(original.canonicalFile, nonExactAlias.canonicalFile)
        for (path in listOf(other.path, wrongDirectory.path, original.name, nonExactAlias.path)) {
            assertTrue(runCatching { TransientLoginHost.requireAttemptCache(root, id, path) }.isFailure)
        }
        assertTrue(original.delete())
        assertTrue(runCatching { TransientLoginHost.requireAttemptCache(root, id, original.path) }.isFailure)
    }

    private class Queue {
        private val tasks = ArrayDeque<() -> Unit>()
        var failure: Throwable? = null
        fun submit(action: () -> Unit) = synchronized(tasks) {
            failure?.let { throw it }
            tasks.addLast(action)
        }
        fun take(): () -> Unit = synchronized(tasks) { tasks.removeFirst() }
        fun runNext() = take().invoke()
        fun size(): Int = synchronized(tasks) { tasks.size }
    }

    private class Clock {
        private val tasks = mutableListOf<Pair<Long, () -> Unit>>()
        var failure: Throwable? = null
        fun schedule(delay: Long, action: () -> Unit) = synchronized(tasks) {
            failure?.let { throw it }
            tasks.add(delay to action)
        }
        fun take(delay: Long): () -> Unit = synchronized(tasks) {
            tasks.removeAt(tasks.indexOfFirst { it.first == delay }).second
        }
    }

    private inner class Fixture(limit: Int = AndroidNativeAdmission.DEFAULT_MAX_METADATA_RECORDS) {
        val ledger = AndroidNativeAdmission(
            "host-process",
            maxMetadataRecords = limit,
            transientOwnersIdle = { host.isIdleForProcessExit() },
        ).also { it.bootstrap(RequiredMarkerProof.Absent) }
        val queue = Queue()
        val cancellation = Queue()
        val clock = Clock()
        val directory = temporary.newFolder()
        val cache = File(directory, "login-cache-1.db")
        val stateFile = File(directory, "tailscale-state").apply { writeText("shared-state") }
        val engines = mutableMapOf<String, FakeEngine>()
        val failures = mutableListOf<String>()
        var factoryFailure: Throwable? = null
        var parseFailure: Throwable? = null
        var parseAction: () -> Unit = {}
        var resolved = true
        var parsedDirectory = directory
        var parsedScopes = emptyMap<String, Set<String>>()
        var configure: (FakeEngine) -> Unit = { }
        val host: TransientLoginHostState = TransientLoginHostState(
            ledger = ledger,
            queue = queue::submit,
            schedule = clock::schedule,
            parseDirectories = {
                parseAction()
                parseFailure?.let { throw it }
                TailscaleDirectoryClaims(setOf(parsedDirectory.canonicalPath) + parsedScopes.values.flatten(), resolved, parsedScopes)
            },
            requireSupported = { },
            createEngine = { id, _, directories, stop ->
                factoryFailure?.let { throw it }
                assertEquals(setOf(directory.canonicalPath), directories)
                FakeEngine(id, stop).also { configure(it); synchronized(engines) { engines[id] = it } }
            },
            logFailure = { stage, _, _ -> synchronized(failures) { failures.add(stage) } },
        )
        fun engine(id: String): FakeEngine = synchronized(engines) { requireNotNull(engines[id]) }
        fun ticket(id: String): AndroidNativeAdmission.Ticket = ledger.seal("host-fence").captured
            .single { it.ticket.kind == AndroidNativeAdmission.Kind.Login && it.ticket.logicalId == id }.ticket

        inner class FakeEngine(val id: String, val stop: () -> Unit) : TransientLoginHostState.Engine {
            var scopedStore: AndroidTailscaleStoreCustody? = null
            override fun bindTailscaleStore(store: AndroidTailscaleStoreCustody) { check(scopedStore == null); scopedStore = store }
            val closes = AtomicInteger()
            val resolver = TransientResolverLifecycle(Executor { task -> cancellation.submit { task.run() } })
            val stages = mutableListOf<String>()
            var nativeRetained = true
            var networkRetained = true
            var fenceFailure: Throwable? = null
            var closeFailure: Throwable? = null
            var serverCloseFailure: Throwable? = null
            var networkCloseFailure: Throwable? = null
            var cacheFailure: Throwable? = null
            var prepareFailure: Throwable? = null
            var startAction: () -> Unit = { }
            var closeAction: () -> Unit = { }
            private val cleanup = TransientHostCleanup(
                beginResolverClose = { stages.add("fence"); resolver.beginClose(); fenceFailure?.let { throw it } },
                closeService = { stages.add("service"); closeAction(); closeFailure?.let { throw it } },
                closeServer = { stages.add("server"); serverCloseFailure?.let { throw it } },
                closeNetwork = { stages.add("network"); networkCloseFailure?.let { throw it } },
                nativeClosed = { nativeRetained = false },
                networkClosed = { networkRetained = false },
                closeCache = { stages.add("cache"); cacheFailure?.let { throw it }; check(!cache.exists() || cache.delete()) },
            )
            override fun prepare(validationTicket: AndroidNativeAdmission.Ticket, stage: (String) -> Unit, cancelled: () -> Boolean) {
                stage("check")
                AndroidNativeValidation.run(ledger, validationTicket, setup = {}, nativeCheck = {})
                cache.writeText(id)
                prepareFailure?.let { throw it }
                check(!cancelled())
            }
            override fun start() = startAction()
            override fun close() {
                closes.incrementAndGet()
                cleanup.close()
            }
        }
    }

    private class Reply<T> {
        val count = AtomicInteger()
        val value = AtomicReference<T>()
        val done = CountDownLatch(1)
        val callback: (T) -> Unit = { count.incrementAndGet(); value.set(it); done.countDown() }
    }

    @Test fun ownerReservationIsCancelledIfIndependentValidationCannotFit() {
        val f = Fixture(2)
        val reply = start(f, "login-A")
        await(reply.done)
        assertEquals(1, reply.count.get())
        assertEquals(AndroidNativeAdmission.CAPACITY_CODE, reply.value.get()!!.code)
        assertEquals(0, f.queue.size())
        assertTrue(f.engines.isEmpty())
        assertFalse(f.cache.exists())
        // The original owner cannot remain Reserved after failed enqueue.
        assertTrue(f.ledger.seal("host-fence").captured.isEmpty())
        assertEquals(AndroidNativeAdmission.MetadataUsage(1, 1, 2, true), f.ledger.metadataUsage())
    }

    @Test fun fullBudgetRejectsTheLastValidationAndEveryQueuedHostEntryBeforeFactory() {
        val f = Fixture(6)
        val first = start(f, "login-A")
        val last = start(f, "login-B")
        assertEquals(2, f.queue.size())
        assertTrue(f.ledger.metadataUsage().capacityClosed)
        f.queue.runNext()
        f.queue.runNext()
        for (reply in listOf(first, last)) {
            await(reply.done)
            assertEquals(1, reply.count.get())
            assertEquals(AndroidNativeAdmission.CAPACITY_CODE, reply.value.get()!!.code)
        }
        assertTrue(f.engines.isEmpty())
        assertFalse(f.cache.exists())
        assertTrue(f.ledger.seal("host-fence").captured.isEmpty())
    }

    @Test fun enteredHostStillClosesAtCapacityAndItsProofRemainsUnknown() {
        val f = Fixture(4)
        val started = start(f, "login-A")
        f.queue.runNext()
        assertEquals(null, started.value.get())
        f.ledger.retireOwner(AndroidNativeAdmission.Kind.Login, "unseen")
        val closed = Reply<AndroidNativeFailure?>()
        f.host.closeCoded("login-A", closed.callback)
        f.queue.runNext()
        await(closed.done)
        assertEquals(null, closed.value.get())
        assertEquals(1, f.engine("login-A").closes.get())
        assertFalse(f.host.running("login-A"))
        assertFalse(f.cache.exists())
        val failed = Reply<AndroidNativeFailure?>()
        f.host.closeCoded("another-unseen", failed.callback)
        await(failed.done)
        assertEquals(AndroidNativeAdmission.CAPACITY_CODE, failed.value.get()!!.code)
        assertEquals(1, failed.count.get())
        val receipt = f.ledger.seal("host-fence")
        assertEquals(AndroidNativeAdmission.State.Unknown, receipt.captured.single { it.ticket.logicalId == "login-A" }.state)
        assertFalse(receipt.coverageComplete)
    }

    @Test fun capacityRejectedQueueCannotPreemptAnAlreadyEnteredSharedDirectoryOwner() {
        val f = Fixture(7)
        start(f, "login-A")
        f.queue.runNext()
        val queued = start(f, "login-B")
        f.ledger.retireOwner(AndroidNativeAdmission.Kind.Login, "fill")
        f.queue.runNext()
        await(queued.done)
        assertEquals(AndroidNativeAdmission.CAPACITY_CODE, queued.value.get()!!.code)
        assertTrue(f.host.running("login-A"))
        assertEquals(0, f.engine("login-A").closes.get())
        assertEquals("login-A", f.cache.readText())
        val closed = close(f, "login-A")
        f.queue.runNext()
        await(closed.done)
        assertEquals(null, closed.value.get())
        assertFalse(f.cache.exists())
    }

    @Test fun actualCloseFailureIsNotReclassifiedByCapacityOrItsMessage() {
        val f = Fixture(4)
        start(f, "login-A")
        f.queue.runNext()
        f.ledger.retireOwner(AndroidNativeAdmission.Kind.Login, "unseen")
        f.engine("login-A").closeFailure = IllegalStateException(AndroidNativeAdmission.CAPACITY_MESSAGE)
        val closed = Reply<AndroidNativeFailure?>()
        f.host.closeCoded("login-A", closed.callback)
        f.queue.runNext()
        await(closed.done)
        assertEquals(null, closed.value.get()!!.code)
        assertTrue(f.host.running("login-A"))
        assertTrue(f.cache.exists())
        assertEquals(AndroidNativeAdmission.State.Unknown, f.ledger.state(f.ticket("login-A")))
    }

    private fun start(f: Fixture, id: String): Reply<TransientLoginHost.StartFailure?> = Reply<TransientLoginHost.StartFailure?>().also {
        f.host.start(id, "same-state-directory", it.callback)
    }
    private fun close(f: Fixture, id: String): Reply<String?> = Reply<String?>().also { f.host.close(id, it.callback) }

    @Test fun lastWindowExitWaitsForLoginCleanupButAllowsClosedHistory() {
        val f = Fixture()
        val id = "last-window"
        val started = start(f, id)
        f.queue.runNext()
        assertEquals(null, started.value.get())
        assertTrue(f.host.running(id))
        assertFalse(f.ledger.admitIdleProcessExit { true })
        val engine = f.engine(id)
        assertEquals(0, engine.closes.get())

        engine.closeFailure = IllegalStateException("deferred")
        // The original native expiry runs after the Activity is gone.
        f.clock.take(300_000).invoke()
        f.queue.runNext()
        assertEquals(1, engine.closes.get())
        assertFalse(f.ledger.admitIdleProcessExit { true })

        engine.closeFailure = null
        f.clock.take(5_000).invoke()
        f.queue.runNext()
        assertEquals(2, engine.closes.get())
        assertFalse(f.host.running(id))
        assertTrue(f.ledger.admitIdleProcessExit { true })
    }

    @Test fun bothProductionHostsUseTheSameEarlyResolverFenceAndLoginKeepsOrdinaryNetworkClose() {
        val directory = File("src/main/java/com/polaris2/app/vpn")
        val login = File(directory, "TransientLoginHost.kt").readText()
        val speedtest = File(directory, "TransientSpeedtestHost.kt").readText()
        for (source in listOf(login, speedtest)) {
            assertTrue(source.contains("private val cleanup = TransientHostCleanup("))
            assertTrue(source.contains("beginResolverClose = { network?.beginResolverClose() }"))
            assertTrue(source.contains("cleanup.close()"))
        }
        assertTrue(login.contains("val createdNetwork = TransientLoginNetwork()"))
        assertTrue(speedtest.contains("resolverUnknown = { cleanupProof = false }"))
    }

    @Test fun loginFencesBeforeNativeJoinWithoutWaitingForSdkCancelAndReentrantOldCloseStaysIsolated() {
        val f = Fixture()
        start(f, "login-A")
        f.queue.runNext()
        val old = f.engine("login-A")
        val query = old.resolver.enterQuery<Int>()
        val queryDone = CountDownLatch(1)
        val writes = AtomicInteger()
        val error = AtomicReference<Throwable?>()
        val signalCalls = AtomicInteger()
        val ownershipLock = checkNotNull(
            f.host.javaClass.getDeclaredField("ownershipLock").apply { isAccessible = true }.get(f.host),
        )
        val resolverGate = checkNotNull(
            old.resolver.javaClass.getDeclaredField("gate").apply { isAccessible = true }.get(old.resolver),
        )
        query.installCancellation {
            assertFalse(Thread.holdsLock(ownershipLock))
            assertFalse(Thread.holdsLock(resolverGate))
            signalCalls.incrementAndGet()
        }
        Thread {
            try { query.awaitAndDeliver { writes.incrementAndGet() } }
            catch (_: CancellationException) { }
            catch (failure: Throwable) { error.set(failure) }
            finally { query.returned(); queryDone.countDown() }
        }.start()
        old.closeAction = {
            assertTrue(old.resolver.snapshot().sealed)
            assertTrue(runCatching { old.resolver.enterQuery<Int>() }.isFailure)
            await(queryDone) // Existing native Close joins query work; the earlier fence makes it return.
            old.stop() // Native callback reenters the exact Entry close while the outer close owns it.
        }
        val closed = close(f, "login-A")
        f.queue.runNext()
        await(closed.done)
        assertEquals(null, closed.value.get())
        assertEquals(null, error.get())
        assertEquals(listOf("fence", "service", "server", "network", "cache"), old.stages)
        assertEquals(0, writes.get())
        assertEquals(0, signalCalls.get())
        assertEquals(1, old.resolver.snapshot().cancellationTasks)
        assertEquals(1, f.cancellation.size())
        assertFalse(old.nativeRetained)
        assertFalse(old.networkRetained)
        assertFalse(f.cache.exists())
        f.queue.runNext()
        assertEquals(1, old.closes.get())
        val duplicate = close(f, "login-A")
        await(duplicate.done)
        start(f, "login-B")
        f.queue.runNext()
        val next = f.engine("login-B")
        old.stop()
        f.queue.runNext()
        f.cancellation.runNext()
        assertEquals(1, signalCalls.get())
        assertEquals(1, old.closes.get())
        assertEquals(0, next.closes.get())
        assertFalse(next.resolver.snapshot().sealed)
        assertEquals("login-B", f.cache.readText())
        assertTrue(f.host.running("login-B"))
        assertEquals(AndroidNativeAdmission.State.Unknown, f.ledger.state(f.ticket("login-A")))
    }

    @Test fun closeStagesKeepRealErrorPriorityAndOriginalReferenceAndCacheConditions() {
        for (failedStage in listOf("fence", "service", "server", "network", "cache")) {
            val f = Fixture()
            start(f, "login-A")
            f.queue.runNext()
            val engine = f.engine("login-A")
            val error = IllegalStateException("actual-$failedStage")
            when (failedStage) {
                "fence" -> engine.fenceFailure = error
                "service" -> {
                    engine.fenceFailure = IllegalStateException("secondary-fence")
                    engine.closeFailure = error
                    engine.serverCloseFailure = IllegalStateException("secondary-server")
                    engine.networkCloseFailure = TransientResolverLifecycle.CleanupUnknown()
                }
                "server" -> {
                    engine.serverCloseFailure = error
                    engine.networkCloseFailure = IllegalStateException("secondary-network")
                }
                "network" -> engine.networkCloseFailure = error
                "cache" -> engine.cacheFailure = error
            }
            val closed = close(f, "login-A")
            f.queue.runNext()
            await(closed.done)
            assertEquals(error.message, closed.value.get())
            val expected = listOf("fence", "service", "server", "network") + if (failedStage == "cache") listOf("cache") else emptyList()
            assertEquals(expected, engine.stages)
            assertEquals(failedStage in listOf("fence", "service", "server"), engine.nativeRetained)
            assertEquals(failedStage != "cache", engine.networkRetained)
            assertTrue(f.cache.exists())
            assertTrue(f.host.running("login-A"))
            assertEquals(AndroidNativeAdmission.State.Unknown, f.ledger.state(f.ticket("login-A")))
        }
    }

    @Test fun loginOperationalCloseDoesNotReturnAlreadyDeliveringJniOrQueuedCancelCounts() {
        val f = Fixture()
        start(f, "login-A")
        f.queue.runNext()
        val old = f.engine("login-A")
        val query = old.resolver.enterQuery<Int>()
        val inJni = CountDownLatch(1)
        val releaseJni = CountDownLatch(1)
        val queryDone = CountDownLatch(1)
        val writes = AtomicInteger()
        val error = AtomicReference<Throwable?>()
        query.installCancellation { }
        query.publish(1)
        Thread {
            try { query.awaitAndDeliver { inJni.countDown(); await(releaseJni); writes.incrementAndGet() } }
            catch (failure: Throwable) { error.set(failure) }
            finally { query.returned(); queryDone.countDown() }
        }.start()
        try {
            await(inJni)
            val closed = close(f, "login-A")
            f.queue.runNext()
            await(closed.done)
            assertEquals(null, closed.value.get())
            assertEquals(1, old.resolver.snapshot().calls)
            assertEquals(1, old.resolver.snapshot().deliveries)
            assertEquals(1, old.resolver.snapshot().cancellationTasks)
            assertEquals(TransientResolverLifecycle.Drain.Unknown, old.resolver.awaitLocalDrain(0, TimeUnit.SECONDS))
            assertEquals(1, old.resolver.snapshot().deliveries)
            start(f, "login-B")
            f.queue.runNext()
            assertTrue(f.host.running("login-B"))
            assertFalse(f.engine("login-B").resolver.snapshot().sealed)
            assertFalse(query.publish(2))
        } finally { releaseJni.countDown() }
        await(queryDone)
        assertEquals(null, error.get())
        assertEquals(1, writes.get())
        assertEquals(0, old.resolver.snapshot().calls)
        assertEquals(0, old.resolver.snapshot().deliveries)
        assertEquals(1, old.resolver.snapshot().cancellationTasks)
        f.cancellation.runNext()
        assertEquals(0, old.resolver.snapshot().cancellationTasks)
        assertEquals(AndroidNativeAdmission.State.Unknown, f.ledger.state(f.ticket("login-A")))
    }

    @Test fun queuedMainPreemptAndLateOldWorkerDoNotCreateNativeOrDeleteSuccessorCache() {
        val f = Fixture()
        val oldReply = start(f, "login-A")
        val delayedOldWorker = f.queue.take()
        val main = MainKernelAttempt<Any>()
        var mainStarts = 0
        f.host.withMainConfig(main, "same-state-directory") { mainStarts++ }
        f.host.closeMain(main) { }
        val nextReply = start(f, "login-B")
        f.queue.runNext()
        assertEquals(null, nextReply.value.get())
        assertEquals("login-B", f.cache.readText())
        delayedOldWorker()
        await(oldReply.done)
        assertTrue(oldReply.value.get() is TransientLoginHost.GeneralFailure)
        assertFalse(f.engines.containsKey("login-A"))
        assertTrue(f.host.running("login-B"))
        assertEquals("login-B", f.cache.readText())
        assertEquals("shared-state", f.stateFile.readText())
        assertEquals(1, mainStarts)
        assertEquals(1, oldReply.count.get())
        assertEquals(1, nextReply.count.get())
    }

    @Test fun stopWaitsForLateJniAndBothWorkerAndCloseCallbacksCompleteOnce() {
        val f = Fixture()
        val inJni = CountDownLatch(1)
        val releaseJni = CountDownLatch(1)
        f.configure = { it.startAction = { inJni.countDown(); await(releaseJni) } }
        val started = start(f, "login-A")
        val workerFinished = CountDownLatch(1)
        Thread { f.queue.runNext(); workerFinished.countDown() }.start()
        await(inJni)
        val stopped = close(f, "login-A")
        val closeStarted = CountDownLatch(1)
        Thread { closeStarted.countDown(); f.queue.runNext() }.start()
        await(closeStarted)
        assertFalse(stopped.done.await(30, TimeUnit.MILLISECONDS))
        assertEquals(0, f.engine("login-A").closes.get())
        releaseJni.countDown()
        await(started.done)
        await(stopped.done)
        await(workerFinished)
        assertTrue(started.value.get() is TransientLoginHost.GeneralFailure)
        assertEquals(null, stopped.value.get())
        assertFalse(f.host.running("login-A"))
        assertFalse(f.cache.exists())
        assertEquals(1, started.count.get())
        assertEquals(1, stopped.count.get())
        assertEquals(1, f.engine("login-A").closes.get())
        assertEquals(AndroidNativeAdmission.State.Unknown, f.ledger.state(f.ticket("login-A")))
    }

    @Test fun oldExpiryAndNativeStopKeepExactDisposedEntryAfterSameCacheSuccessorStarts() {
        val f = Fixture()
        start(f, "login-A")
        f.queue.runNext()
        val expiry = f.clock.take(300_000)
        val oldEngine = f.engine("login-A")
        val closed = close(f, "login-A")
        f.queue.runNext()
        await(closed.done)
        assertFalse(f.cache.exists())
        start(f, "login-B")
        f.queue.runNext()
        expiry()
        oldEngine.stop()
        f.queue.runNext()
        f.queue.runNext()
        assertEquals(1, oldEngine.closes.get())
        assertEquals(0, f.engine("login-B").closes.get())
        assertEquals("login-B", f.cache.readText())
        assertTrue(f.host.running("login-B"))
        assertEquals("shared-state", f.stateFile.readText())
    }

    @Test fun oldFailedCloseRetryCannotDeleteNewCacheAfterPredecessorDisposes() {
        val f = Fixture()
        start(f, "login-A")
        f.queue.runNext()
        val old = f.engine("login-A")
        old.closeFailure = IllegalStateException("network close failed")
        val firstClose = close(f, "login-A")
        f.queue.runNext()
        assertTrue(firstClose.value.get()!!.contains("network close failed"))
        assertEquals("login-A", f.cache.readText())
        val retry = f.clock.take(5_000)
        old.closeFailure = null
        val next = start(f, "login-B")
        f.queue.runNext()
        assertEquals(null, next.value.get())
        assertEquals(2, old.closes.get())
        assertEquals("login-B", f.cache.readText())
        retry()
        f.queue.runNext()
        assertEquals(2, old.closes.get())
        assertEquals(0, f.engine("login-B").closes.get())
        assertEquals("login-B", f.cache.readText())
        assertTrue(f.host.running("login-B"))
    }

    @Test fun actualCloseFailureBlocksSuccessorAndMainClaimUntilCleanupSucceeds() {
        val f = Fixture()
        start(f, "login-A")
        f.queue.runNext()
        f.engine("login-A").closeFailure = IllegalStateException("native close failed")
        val failed = close(f, "login-A")
        f.queue.runNext()
        assertTrue(failed.value.get()!!.contains("native close failed"))
        val next = start(f, "login-B")
        f.queue.runNext()
        assertTrue(next.value.get() is TransientLoginHost.GeneralFailure)
        assertFalse(f.engines.containsKey("login-B"))
        val main = MainKernelAttempt<Any>()
        val mainStarts = AtomicInteger()
        assertTrue(runCatching { f.host.withMainConfig(main, "same-state-directory") { mainStarts.incrementAndGet() } }.isFailure)
        assertEquals(0, mainStarts.get())
        assertEquals("login-A", f.cache.readText())
        assertEquals(1, failed.count.get())
        assertEquals(1, next.count.get())
    }

    @Test fun runtimeClaimRejectsPendingAndUnclosedLoginAndNeverPreemptsIt() {
        val f = Fixture()
        val main = MainKernelAttempt<Any>()
        val directories = setOf(File(f.directory, "taildrop").canonicalPath)
        val scope = runtimeScope(f.directory, 1)
        val login = start(f, "login-A")
        assertFalse(f.host.validateRuntimeDirectories(main, directories) { true })
        assertFalse(f.host.claimRuntimeDirectories(main, scope, directories) { true })
        f.queue.runNext()
        assertNull(login.value.get())
        assertEquals(0, f.engine("login-A").closes.get())

        f.engine("login-A").closeFailure = IllegalStateException("native close failed")
        close(f, "login-A")
        f.queue.runNext()
        assertFalse(f.host.claimRuntimeDirectories(main, scope, directories) { true })
        assertEquals(1, f.engine("login-A").closes.get())
        f.engine("login-A").closeFailure = null
        f.clock.take(5_000).invoke()
        f.queue.runNext()

        assertTrue(f.host.validateRuntimeDirectories(main, directories) { true })
        assertFalse(f.host.claimRuntimeDirectories(main, scope, directories) { false })
        assertFalse(f.host.claimRuntimeDirectories(main, scope, directories, retainScope = { false }) { true })
        assertTrue(f.host.validateRuntimeDirectories(main, directories) { true })
        assertTrue(f.host.claimRuntimeDirectories(main, scope, directories) { true })
        val blocked = start(f, "login-B")
        f.queue.runNext()
        assertTrue(blocked.value.get() is TransientLoginHost.GeneralFailure)
        assertFalse(f.engines.containsKey("login-B"))
        assertTrue(f.host.releaseRuntimeDirectories(main, scope))
        val next = start(f, "login-C")
        f.queue.runNext()
        assertNull(next.value.get())
        assertTrue(f.host.running("login-C"))
    }

    @Test fun unknownRuntimeHistoryRetentionKeepsTheOriginalDirectoryClaim() {
        val f = Fixture()
        val main = MainKernelAttempt<Any>()
        val scope = runtimeScope(f.directory, 1)
        val paths = setOf(f.directory.canonicalPath)
        assertTrue(runCatching {
            f.host.claimRuntimeDirectories(main, scope, paths, retainScope = { error("uncertain") }) { true }
        }.isFailure)
        assertFalse(f.host.validateRuntimeDirectories(main, paths) { true })
        assertFalse(f.host.releaseRuntimeDirectories(main, scope.copy(runNonce = "d".repeat(64))))
        assertTrue(f.host.releaseRuntimeDirectories(main, scope))
        assertTrue(f.host.validateRuntimeDirectories(main, paths) { true })
    }

    @Test fun runtimeReleaseRetainsTheOriginalScopeAcrossMainCloseAndLateCallbacks() {
        val f = Fixture()
        val original = MainKernelAttempt<Any>()
        val successor = MainKernelAttempt<Any>()
        val directories = setOf(f.directory.canonicalPath)
        val scope = runtimeScope(f.directory, 1)
        f.parsedDirectory = File(f.directory.parentFile, f.directory.name + "-cold")
        f.host.withMainConfig(original, "separate-cold-directory") {
            assertTrue(f.host.claimRuntimeDirectories(original, scope, directories) { true })
        }
        f.parsedDirectory = f.directory
        assertTrue(runCatching { f.host.withMainConfig(original, "overlapping-whole-reload") { } }.isFailure)
        assertFalse(f.host.claimRuntimeDirectories(original, scope.copy(resourceSequence = 2), directories) { true })
        val adjacent = File(f.directory.parentFile, f.directory.name + "-sibling").canonicalFile
        val siblingScope = runtimeScope(adjacent, 2).copy(configDigest = "c".repeat(64))
        assertTrue(f.host.claimRuntimeDirectories(original, siblingScope, setOf(adjacent.path)) { true })
        val thirdDir = File(f.directory.parentFile, f.directory.name + "-third").canonicalFile
        val samePlan = runtimeScope(thirdDir, 3)
        assertTrue(f.host.claimRuntimeDirectories(original, samePlan, setOf(thirdDir.path)) { true })
        assertEquals(setOf(scope, samePlan), f.host.observeRuntimeScopes(original, scope.incarnation, scope.configDigest) { true }?.toSet())
        assertNull(f.host.observeRuntimeScopes(original, "other-incarnation", scope.configDigest) { true })
        assertNull(f.host.observeRuntimeScopes(original, scope.incarnation, scope.configDigest) { it == scope })
        assertNull(f.host.observeRuntimeScopes(successor, scope.incarnation, scope.configDigest) { true })
        assertFalse(f.host.releaseRuntimeDirectories(original, scope.copy(generation = scope.generation + 1)))

        original.revokeAndDetachTun()
        assertFalse(f.host.claimRuntimeDirectories(original, runtimeScope(f.cache, 4), setOf(f.cache.path)) { true })
        assertNull(f.host.observeRuntimeScopes(original, scope.incarnation, scope.configDigest) { true })
        f.host.closeMain(original) { }
        assertFalse(f.host.releaseRuntimeDirectories(successor, scope))
        assertTrue(f.host.releaseRuntimeDirectories(original, siblingScope))
        assertTrue(f.host.releaseRuntimeDirectories(original, samePlan))
        assertFalse(f.host.validateRuntimeDirectories(successor, directories) { true })
        assertTrue(runCatching { f.host.withMainConfig(successor, "same-state-directory") { } }.isFailure)

        assertTrue(f.host.releaseRuntimeDirectories(original, scope))
        assertTrue(f.host.claimRuntimeDirectories(successor, scope, directories) { true })
        assertFalse(f.host.releaseRuntimeDirectories(original, scope))
        assertFalse(f.host.validateRuntimeDirectories(successor, directories) { true })
        assertTrue(f.host.releaseRuntimeDirectories(successor, scope))
        assertTrue(f.host.validateRuntimeDirectories(successor, directories) { true })
    }

    @Test fun runtimeAdditionConflictsWithTheSameAttemptsCanonicalColdDirectory() {
        val f = Fixture()
        val main = MainKernelAttempt<Any>()
        val alias = File(temporary.newFolder("aliases"), "old-state")
        Files.createSymbolicLink(alias.toPath(), f.directory.toPath())
        f.parsedDirectory = alias
        f.host.withMainConfig(main, "cold-alias") {}
        val scope = runtimeScope(f.directory, 1)
        val actual = setOf(f.directory.canonicalPath)
        assertFalse(f.host.validateRuntimeDirectories(main, actual) { true })
        assertFalse(f.host.claimRuntimeDirectories(main, scope, actual) { true })
        assertFalse(f.host.releaseRuntimeDirectories(main, scope))
        f.host.withMainConfig(main, "same-cold-directory-reload") {}
    }

    @Test fun strictReloadCanReserveOnlyTheExactOriginalWriterUntilItsJoinedRelease() {
        val f = Fixture()
        val original = MainKernelAttempt<Any>()
        val foreign = MainKernelAttempt<Any>()
        val scope = runtimeScope(f.directory, 1)
        val paths = setOf(f.directory.canonicalPath)
        assertTrue(f.host.claimRuntimeDirectories(original, scope, paths) { true })
        assertTrue(runCatching {
            f.host.withMainReload(foreign, "config", { true }, { error("foreign scope seen") }) { error("foreign reload entered") }
        }.exceptionOrNull()?.message?.contains("端点") == true)
        assertTrue(runCatching {
            f.host.withMainReload(original, "config", { true }, { it == scope.copy(generation = 9) }) { error("unverified reload entered") }
        }.exceptionOrNull()?.message?.contains("端点") == true)
        val failure = IllegalStateException("native close unknown")
        assertEquals(failure, runCatching {
            f.host.withMainReload(original, "config", { true }, { it == scope }) { throw failure }
        }.exceptionOrNull())
        assertTrue(f.host.hasRuntimeDirectoryClaims(original))
        assertFalse(f.host.releaseRuntimeDirectories(foreign, scope))
        assertFalse(f.host.validateRuntimeDirectories(original, paths) { true })

        f.host.withMainReload(original, "config", { true }, { it == scope }) {
            assertTrue(f.host.releaseRuntimeDirectories(original, scope))
            assertFalse(f.host.hasRuntimeDirectoryClaims(original))
            val login = start(f, "login-after-release")
            f.queue.runNext()
            assertTrue(login.value.get() is TransientLoginHost.GeneralFailure)
        }
        // The replacement now holds the same path as a normal cold claim.
        assertFalse(f.host.validateRuntimeDirectories(original, paths) { true })
    }

    @Test fun startupRetirementSettlesTheOriginalDuringReloadAndStop() {
        val f = Fixture()
        val main = MainKernelAttempt<Any>(nativeTicket = f.ledger.reserveOwner(AndroidNativeAdmission.Kind.Main, "main"))
        val store = main.bindTailscaleStore(f.ledger)
        assertTrue(f.ledger.enterBirth(checkNotNull(main.nativeTicket)))
        val foreign = MainKernelAttempt<Any>()
        val state = f.directory.canonicalPath
        val taildrop = "$state/Taildrop"
        val paths = RuntimeTailscaleStatePaths(state, state)
        val first = setOf(state, taildrop)
        val secondState = temporary.newFolder().canonicalPath
        val second = setOf(secondState, "$secondState/Taildrop")
        fun child(nonce: String, tag: String, directory: String) =
            ScopedNativeFixture.run(nonce, "physical $nonce", listOf(tag)).also {
                it.getJSONArray("nodes").getJSONObject(0).put("stateDirectory", directory)
                    .put("stateFile", "$directory/tailscaled.state")
            }
        val parent = ScopedNativeFixture.run("a", "startup", emptyList())
        val original = child("b", "first", state)
        val sibling = child("c", "second", secondState)
        var native = ScopedNativeFixture.export()
        f.parsedScopes = mapOf("first" to first, "second" to second)
        f.host.withMainConfig(main, "startup") {
            store.invoke("startup", { native }, { it }) {
                native = ScopedNativeFixture.export(parent, original, sibling)
                ScopedNativeFixture.cohort(parent, original, sibling)
            }
        }
        assertFalse(f.host.retireOriginalDirectories(foreign, "first", paths, taildrop))
        assertFalse(f.host.retireOriginalDirectories(main, "second", paths, taildrop))
        assertFalse(f.host.retireOriginalDirectories(main, "first", paths, "$state/other"))

        val nextParent = ScopedNativeFixture.run("d", "reload", emptyList())
        val replacement = child("e", "first", state)
        f.parsedScopes = mapOf("first" to first)
        f.host.withMainReload(main, "reload", { true }, { false }) {
            store.invoke("reload", { native }, { it }) {
                assertTrue(f.host.retireOriginalDirectories(main, "first", paths, taildrop))
                assertFalse(f.host.retireOriginalDirectories(main, "first", paths, taildrop))
                assertFalse(f.host.validateRuntimeDirectories(main, first) { true })
                assertFalse(f.host.validateRuntimeDirectories(main, second) { true })
                native = ScopedNativeFixture.export(ScopedNativeFixture.retired(parent),
                    ScopedNativeFixture.retired(original), ScopedNativeFixture.retired(sibling), nextParent, replacement)
                ScopedNativeFixture.cohort(nextParent, replacement)
            }
            // The native census already describes the replacement, but the host has not published it yet.
            assertFalse(f.host.retireOriginalDirectories(main, "first", paths, taildrop))
        }
        assertFalse(f.host.validateRuntimeDirectories(main, first) { true })
        assertTrue(f.host.validateRuntimeDirectories(main, second) { true })
        assertEquals("d".repeat(64), store.startupParentNonce())
        assertEquals(listOf("e".repeat(64)), store.startupChildren().map { it.nonce })
        main.revokeAndDetachTun()
        f.host.closeMain(main) {
            assertTrue(f.host.retireOriginalDirectories(main, "first", paths, taildrop))
            assertFalse(f.host.retireOriginalDirectories(main, "first", paths, taildrop))
            assertTrue(f.host.validateRuntimeDirectories(foreign, first) { true })
        }
        assertFalse(f.host.retireOriginalDirectories(main, "first", paths, taildrop))
    }

    @Test fun runtimeCallbacksDoNotWaitForTransientNativeStartup() {
        val f = Fixture()
        val main = MainKernelAttempt<Any>()
        val directory = File(f.directory.parentFile, f.directory.name + "-sibling").canonicalFile
        val directories = setOf(directory.path)
        val original = runtimeScope(directory, 1)
        val another = runtimeScope(directory, 2)
        assertTrue(f.host.claimRuntimeDirectories(main, original, directories) { true })
        val entered = CountDownLatch(1)
        val finishStart = CountDownLatch(1)
        f.configure = { it.startAction = { entered.countDown(); await(finishStart) } }
        val login = start(f, "login-A")
        val worker = Thread(f.queue.take()).also { it.start() }
        try {
            await(entered)
            assertFalse(f.host.validateRuntimeDirectories(main, directories) { error("must fail at the lock") })
            assertFalse(f.host.claimRuntimeDirectories(main, another, directories) { error("must fail at the lock") })
            assertNull(f.host.observeRuntimeScopes(main, original.incarnation, original.configDigest) { error("must fail at the lock") })
            assertTrue(f.host.releaseRuntimeDirectories(main, original))
            assertEquals(1L, finishStart.count)
        } finally {
            finishStart.countDown()
        }
        await(login.done)
        worker.join(2_000)
        assertNull(login.value.get())
        assertTrue(f.host.claimRuntimeDirectories(main, another, directories) { true })
    }

    @Test fun unresolvedLegacyPathsCannotRunAlongsideRuntimeClaims() {
        val f = Fixture()
        val main = MainKernelAttempt<Any>()
        val directory = File(f.directory.parentFile, f.directory.name + "-sibling").canonicalFile
        val directories = setOf(directory.path)
        val scope = runtimeScope(directory, 1)
        f.resolved = false
        f.host.withMainConfig(main, "legacy-config") {
            assertFalse(f.host.claimRuntimeDirectories(main, scope, directories) { true })
        }
        f.host.closeMain(main) {}
        val legacy = start(f, "legacy")
        f.queue.runNext()
        assertNull(legacy.value.get())
        assertFalse(f.host.validateRuntimeDirectories(main, directories) { true })
        close(f, "legacy")
        f.queue.runNext()
        assertTrue(f.host.claimRuntimeDirectories(main, scope, directories) { true })
        assertTrue(runCatching { f.host.withMainConfig(main, "legacy-config") {} }.isFailure)
        val blocked = start(f, "another-legacy")
        f.queue.runNext()
        assertTrue(blocked.value.get() is TransientLoginHost.GeneralFailure)
        assertFalse(f.engines.containsKey("another-legacy"))
    }

    @Test fun runtimePathsRequireTheAppPrivateStateAndExplicitTaildrop() {
        val root = temporary.newFolder("app-data").canonicalFile
        val state = File(root, "polaris/tailscale/node").apply { check(mkdirs()) }
        val taildrop = File(state, "Taildrop")
        val paths = setOf(state.path, taildrop.path)
        assertEquals(paths, AndroidRuntimeTailscaleBridge.controlledDirectories(root, state.path, taildrop.path)?.paths)
        val legacy = org.json.JSONObject().put("type", "tailscale").put("state_directory", state.path)
        val config = org.json.JSONObject().put("endpoints", org.json.JSONArray().put(legacy))
        assertEquals(TailscaleDirectoryClaims(setOf(state.path), false), TransientLoginHost.tailscaleDirectoryClaims(config.toString()))
        legacy.put("taildrop_directory", taildrop.path)
        assertEquals(TailscaleDirectoryClaims(paths), TransientLoginHost.tailscaleDirectoryClaims(config.toString()))
        legacy.put("tag", "original")
        assertEquals(TailscaleDirectoryClaims(paths, originalScopes = mapOf("original" to paths)),
            TransientLoginHost.tailscaleDirectoryClaims(config.toString()))
        legacy.remove("tag")

        for (bad in listOf("", "Taildrop", File(root, "Taildrop").path, File(state, "../Taildrop").path)) {
            assertNull(AndroidRuntimeTailscaleBridge.controlledDirectories(root, state.path, bad))
        }
        Files.createSymbolicLink(taildrop.toPath(), root.toPath())
        assertNull(AndroidRuntimeTailscaleBridge.controlledDirectories(root, state.path, taildrop.path))
        assertEquals(TailscaleDirectoryClaims(setOf(state.path, root.path)), TransientLoginHost.tailscaleDirectoryClaims(config.toString()))
    }

    private fun runtimeScope(directory: File, sequence: Long) = RuntimeTailscaleWriterScope(
        "incarnation", sequence, 7, "a".repeat(64), "b".repeat(64), "ts-node", directory.path,
        File(directory, "Taildrop").path,
    )

    @Test fun mainClaimIsVisibleWhileMainJniBlocksAndStopCannotRestoreOldClaim() {
        val f = Fixture()
        val main = MainKernelAttempt<Any>()
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val finished = CountDownLatch(1)
        val failure = AtomicReference<Throwable?>()
        Thread {
            failure.set(runCatching { f.host.withMainConfig(main, "same-state-directory", { !main.revoked }) {
                entered.countDown(); await(release)
            } }.exceptionOrNull())
            finished.countDown()
        }.start()
        await(entered)
        val login = start(f, "login-A")
        f.queue.runNext()
        assertTrue(login.value.get()!!.message.contains("ownership"))
        assertFalse(f.engines.containsKey("login-A"))
        main.revokeAndDetachTun()
        f.host.closeMain(main) { }
        release.countDown()
        await(finished)
        assertTrue(failure.get() is IllegalStateException)
        val next = start(f, "login-B")
        f.queue.runNext()
        assertEquals(null, next.value.get())
        assertTrue(f.host.running("login-B"))
    }

    @Test fun closeBeforeStartAndQueueFailuresReplyOnceWithoutNativeOrReplay() {
        val f = Fixture()
        val beforeStart = close(f, "login-A")
        await(beforeStart.done)
        val replay = start(f, "login-A")
        await(replay.done)
        assertTrue(replay.value.get() is TransientLoginHost.GeneralFailure)
        assertEquals(0, f.queue.size())
        f.queue.failure = IllegalStateException("rejected")
        val queued = start(f, "login-B")
        await(queued.done)
        assertEquals(1, queued.count.get())
        assertFalse(f.engines.containsKey("login-B"))
        f.queue.failure = null
        val secondReplay = start(f, "login-B")
        await(secondReplay.done)
        assertTrue(secondReplay.value.get() is TransientLoginHost.GeneralFailure)
        assertEquals(0, f.queue.size())
    }

    @Test fun factoryPrepareAndTimerExceptionsDisposeAndCompleteTheCallerOnce() {
        for (failureAt in listOf("factory", "prepare", "expiry")) {
            val f = Fixture()
            when (failureAt) {
                "factory" -> f.factoryFailure = IllegalStateException("partial factory")
                "prepare" -> f.configure = { it.prepareFailure = IllegalStateException("partial prepare") }
                "expiry" -> f.clock.failure = IllegalStateException("timer unavailable")
            }
            val result = start(f, "login-A")
            f.queue.runNext()
            await(result.done)
            assertEquals(1, result.count.get())
            assertTrue(result.value.get() is TransientLoginHost.GeneralFailure)
            assertEquals(if (failureAt == "prepare") "TAILSCALE_LOGIN_CONFIG_CHECK_FAILED" else null, result.value.get()?.code)
            assertFalse(f.host.running("login-A"))
            assertFalse(f.cache.exists())
            assertEquals(AndroidNativeAdmission.State.Unknown, f.ledger.state(f.ticket("login-A")))
        }
    }

    @Test fun callbackExceptionsDoNotBecomeQueueFailureOrRemoveARunningOwner() {
        val f = Fixture()
        val startReplies = AtomicInteger()
        f.host.start("login-A", "same-state-directory") { startReplies.incrementAndGet(); error("caller failed") }
        f.queue.runNext()
        assertEquals(1, startReplies.get())
        assertTrue(f.host.running("login-A"))
        assertEquals(0, f.engine("login-A").closes.get())
        assertEquals("login-A", f.cache.readText())
        val closeReplies = AtomicInteger()
        f.host.close("login-A") { closeReplies.incrementAndGet(); error("caller failed") }
        f.queue.runNext()
        assertEquals(1, closeReplies.get())
        assertEquals(1, f.engine("login-A").closes.get())
        assertFalse(f.host.running("login-A"))
        assertFalse(f.cache.exists())
        assertEquals(listOf("callback", "callback"), f.failures)
    }

    @Test fun failedCloseQueueAndRetryTimerPreserveOwnerAndReplyOnce() {
        val f = Fixture()
        start(f, "login-A")
        f.queue.runNext()
        f.queue.failure = IllegalStateException("close queue rejected")
        val rejected = close(f, "login-A")
        await(rejected.done)
        assertEquals(1, rejected.count.get())
        assertTrue(f.host.running("login-A"))
        assertEquals(0, f.engine("login-A").closes.get())
        f.queue.failure = null
        f.engine("login-A").closeFailure = IllegalStateException("close failed")
        f.clock.failure = IllegalStateException("retry timer rejected")
        val retryRejected = close(f, "login-A")
        f.queue.runNext()
        await(retryRejected.done)
        assertEquals(1, retryRejected.count.get())
        assertTrue(f.host.running("login-A"))
        assertEquals("login-A", f.cache.readText())
        assertEquals(listOf("retry"), f.failures)
    }

    @Test fun typedOldCloseSelectsOriginalEntryAndLateCompletionCannotCloseSuccessor() {
        val f = Fixture()
        val started = start(f, "login-A")
        f.queue.runNext(); await(started.done)
        val old = f.engine("login-A")
        val binding = checkNotNull(old.scopedStore).wire()
        assertEquals("login-A", binding.getString("logicalInstanceId"))
        val closed = Reply<AndroidNativeFailure?>()
        f.host.closeTailscale(binding, closed.callback)
        f.queue.runNext(); await(closed.done)
        assertEquals(null, closed.value.get())
        assertEquals(1, old.closes.get())
        val nextStarted = start(f, "login-B")
        f.queue.runNext(); await(nextStarted.done)
        val next = f.engine("login-B")
        val late = Reply<AndroidNativeFailure?>()
        f.host.closeTailscale(binding, late.callback); await(late.done)
        assertEquals(null, late.value.get())
        assertEquals(0, next.closes.get())
        assertTrue(f.host.running("login-B"))
        val forged = org.json.JSONObject(binding.toString()).put("logicalInstanceId", "login-B")
        val rejected = Reply<AndroidNativeFailure?>()
        f.host.closeTailscale(forged, rejected.callback); await(rejected.done)
        assertEquals("nativeRetirementUnknown", rejected.value.get()!!.message)
        assertEquals(0, next.closes.get())
        assertEquals(null, old.scopedStore!!.closedRelation(ScopedNativeFixture.file("one")))
        val cleanup = close(f, "login-B"); f.queue.runNext(); await(cleanup.done)
    }

    @Test fun coldCreateEngineFailureBeforeStoreBindingKeepsExactTupleReadableAndClosable() {
        val f = Fixture(); val tuple = ScopedNativeFixture.warm(f.ledger, "warm-factory")
        f.ledger.beginWarm(tuple)
        f.factoryFailure = IllegalStateException("factory entered then failed")
        val reply = Reply<TransientLoginHost.StartFailure?>()
        f.host.start("warm-factory", ScopedNativeFixture.warmConfig, reply.callback)
        assertTrue(f.ledger.readWarm(tuple).getString("childNativeTicketId").isNotEmpty())
        f.queue.runNext(); await(reply.done)
        assertTrue(reply.value.get() != null); assertTrue(f.engines.isEmpty())
        val management = f.ledger.readWarm(tuple)
        assertEquals("Unknown", management.getString("globalState"))
        assertTrue(management.getBoolean("held")); assertFalse(management.has("runtime"))
        val close = Reply<AndroidNativeFailure?>()
        f.ledger.beginWarmClose(tuple, "warm-close")
        f.host.closeTailscale(tuple, close.callback)
        if (f.queue.size() > 0) f.queue.runNext()
        await(close.done)
        assertEquals(null, close.value.get())
        assertTrue(f.ledger.readWarm(tuple).getBoolean("held"))
        assertTrue(runCatching { f.ledger.finishWarm(tuple) }.isFailure)
        val next = Reply<TransientLoginHost.StartFailure?>()
        f.host.start("warm-factory", ScopedNativeFixture.warmConfig, next.callback)
        await(next.done); assertTrue(next.value.get() != null)
        assertTrue(f.engines.isEmpty())
    }

    @Test fun warmPreparationFailureBeforeNativeCanCancelOnlyAfterTheRegistrationLeaseCloses() {
        val f = Fixture(); val tuple = ScopedNativeFixture.warm(f.ledger, "warm-parse")
        f.ledger.beginWarm(tuple); f.parseFailure = IllegalStateException("parser rejected")
        val reply = Reply<TransientLoginHost.StartFailure?>()
        f.host.start("warm-parse", ScopedNativeFixture.warmConfig, reply.callback)
        await(reply.done)
        assertTrue(reply.value.get() != null); assertTrue(f.engines.isEmpty()); assertEquals(0, f.queue.size())
        val management = f.ledger.readWarm(tuple)
        assertEquals("CancelledBeforeBirth", management.getString("globalState"))
        assertFalse(management.getBoolean("childRegistrationOpen")); assertEquals("", management.getString("childNativeTicketId"))
        assertTrue(f.ledger.finishWarm(tuple).getBoolean("released"))
    }

    @Test fun warmCloseDuringOriginalParsingCancelsExactTicketWithoutGuessingPendingChild() {
        val f = Fixture(); val tuple = ScopedNativeFixture.warm(f.ledger, "warm-parsing")
        f.ledger.beginWarm(tuple)
        val parsing = CountDownLatch(1); val resume = CountDownLatch(1)
        f.parseAction = { parsing.countDown(); await(resume) }
        val reply = Reply<TransientLoginHost.StartFailure?>()
        val thread = Thread { f.host.start("warm-parsing", ScopedNativeFixture.warmConfig, reply.callback) }
        thread.start(); await(parsing)
        assertTrue(f.ledger.readWarm(tuple).getBoolean("childRegistrationOpen"))
        val closed = Reply<AndroidNativeFailure?>()
        f.ledger.beginWarmClose(tuple, "same-parsing-close")
        f.host.closeTailscale(tuple, closed.callback); await(closed.done)
        assertEquals(null, closed.value.get())
        assertEquals("CancelledBeforeBirth", f.ledger.readWarm(tuple).getString("globalState"))
        assertTrue(runCatching { f.ledger.finishWarm(tuple) }.isFailure)
        resume.countDown(); thread.join(2_000); assertFalse(thread.isAlive); await(reply.done)
        assertTrue(reply.value.get() != null); assertTrue(f.engines.isEmpty()); assertEquals(0, f.queue.size())
        assertFalse(f.ledger.readWarm(tuple).getBoolean("childRegistrationOpen"))
        assertTrue(f.ledger.finishWarm(tuple).getBoolean("released"))
    }

}
