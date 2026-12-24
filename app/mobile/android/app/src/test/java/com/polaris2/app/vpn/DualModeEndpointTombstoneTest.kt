package com.polaris2.app.vpn

import java.util.concurrent.CountDownLatch
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import org.json.JSONObject

class DualModeEndpointTombstoneTest {
    private fun dual(port: Int, mode: String = "normal") = """
        {"experimental":{"clash_api":{"default_mode":"$mode"}},
         "services":[{"type":"api","listen":"127.0.0.1","listen_port":$port,"secret":"redacted"}]}
    """.trimIndent()
    private val ordinary = """{"services":[{"type":"api","listen_port":9091}]}"""

    private inline fun <reified T : Throwable> rejects(action: () -> Unit) {
        try { action(); fail("expected ${T::class.java.simpleName}") }
        catch (error: Throwable) { if (error !is T) throw error }
    }

    @Test fun destroyThenSystemStartCannotReuseOldDualEndpoint() {
        val process = DualModeEndpointTombstone()
        assertEquals(18001, process.claimBirth(dual(18001)))
        // The BoxService and its attempt may be gone; process tombstone remains.
        rejects<DualModeEndpointTombstone.Retired> { process.requireFreshBridgeEndpoint(dual(18001)) }
        rejects<DualModeEndpointTombstone.Retired> { process.claimBirth(dual(18001)) }
    }

    @Test fun failedBirthRetiresEndpointButBridgeFreshPortCanStart() {
        val process = DualModeEndpointTombstone()
        process.claimBirth(dual(18001, "mesh-direct")) // native birth subsequently fails
        rejects<DualModeEndpointTombstone.Retired> { process.claimBirth(dual(18001)) }
        assertEquals(18002, process.claimBirth(dual(18002)))
        process.requireFreshBridgeEndpoint(dual(18003))
    }

    @Test fun dualModeReloadIsRefusedBeforeNativeAndLeavesActiveEndpointClaimed() {
        val process = DualModeEndpointTombstone()
        process.claimBirth(dual(18001))
        rejects<DualModeEndpointTombstone.ReloadRequiresReconnect> {
            process.requireReloadAllowed(true, dual(18001, "mesh-direct"))
        }
        rejects<DualModeEndpointTombstone.ReloadRequiresReconnect> {
            process.requireReloadAllowed(true, ordinary)
        }
        rejects<DualModeEndpointTombstone.Retired> { process.claimBirth(dual(18001)) }
    }

    @Test fun ordinaryReloadAndNewProcessFirstAlwaysOnRetainExistingBehavior() {
        val process = DualModeEndpointTombstone()
        assertNull(process.claimBirth(ordinary))
        process.requireReloadAllowed(false, ordinary)
        rejects<DualModeEndpointTombstone.ReloadRequiresReconnect> {
            process.requireReloadAllowed(false, dual(18001))
        }
        val freshProcess = DualModeEndpointTombstone()
        assertEquals(18001, freshProcess.claimBirth(dual(18001)))
    }

    @Test fun malformedDualEndpointFailsClosedWithoutLeakingConfig() {
        val process = DualModeEndpointTombstone()
        rejects<DualModeEndpointTombstone.Invalid> {
            process.claimBirth(dual(0))
        }
        rejects<DualModeEndpointTombstone.Invalid> {
            process.claimBirth(dual(18001, "unexpected"))
        }
    }

    /** The tile and widgets may reuse the last core only while nothing it was built from has changed. */
    @Test fun userStartRequiresTheLastCoreConfigAndTheSavedConfigItApplied() {
        val directory = java.nio.file.Files.createTempDirectory("user-start").toFile()
        try {
            val lastStart = java.io.File(directory, "last-start.sha256")
            val runtime = java.io.File(directory, "runtime.json").apply { writeText(dual(18001)) }
            val saved = java.io.File(directory, "config.json").apply { writeText("node-a") }
            val started = SystemStart.sha256(dual(18001).toByteArray())
            val applied = SystemStart.sha256("node-a".toByteArray())
            val process = DualModeEndpointTombstone()
            fun start(appliedDigest: String = applied) =
                SystemStart.requireUserStart(lastStart, runtime, saved, appliedDigest, process)

            rejects<IllegalStateException> { start() }
            lastStart.writeText(started)
            assertEquals(started, start())
            rejects<IllegalStateException> { start("") }
            saved.writeText("node-b")
            rejects<IllegalStateException> { start() }
            saved.writeText("node-a")
            runtime.writeText(ordinary)
            rejects<IllegalStateException> { start() }
            runtime.writeText(dual(18001))
            process.claimBirth(dual(18001))
            rejects<DualModeEndpointTombstone.Retired> { start() }
        } finally { directory.deleteRecursively() }
    }

    @Test fun trafficTotalCountsEachServerOnce() {
        val old = JSONObject("""{"download":100,"upload":10}""")
        val initial = WidgetTraffic.fromJson(old)
        assertEquals(WidgetTraffic(download = 100, upload = 10), initial)

        val traffic = TrafficTotal(initial)
        val firstSample = WidgetTraffic(40, 4, 24, 20, 2, 0)
        traffic.record(1, firstSample) {}
        // The original server supplies the cumulative totals across a reload
        // and the last sample includes both unobserved bytes and dial outcomes.
        val final = WidgetTraffic(50, 5, 30, 25, 3, 2)
        val firstTotal = WidgetTraffic(150, 15, 30, 25, 3, 2)
        traffic.record(1, final, terminal = true) { assertEquals(firstTotal, it) }
        traffic.record(1, firstSample) { fail("An older queued reading cannot update the final checkpoint") }
        traffic.record(1, final, terminal = true) { fail("A final checkpoint may be committed only once") }
        assertEquals(firstTotal, traffic.value)

        val newServer = WidgetTraffic(70, 7, 70, 7, 5, 3)
        traffic.record(2, newServer) {} // A new lifetime can already exceed the previous one at first sample.
        traffic.record(1, firstSample) { fail("A retired server cannot update the new generation") }
        val secondTotal = WidgetTraffic(220, 22, 100, 32, 8, 5)
        assertEquals(secondTotal, traffic.value)

        val reinstated = TrafficTotal(WidgetTraffic.fromJson(traffic.value.toJson()))
        assertEquals(secondTotal, reinstated.value)
        reinstated.record(1, WidgetTraffic(3, 1, 0, 4, 0, 1)) {}
        assertEquals(WidgetTraffic(223, 23, 100, 36, 8, 6), reinstated.value)
    }

    @Test fun terminalTrafficWriteFollowsAnInFlightPeriodicWrite() {
        val traffic = TrafficTotal(WidgetTraffic())
        val writing = CountDownLatch(1)
        val allowWrite = CountDownLatch(1)
        val finishing = CountDownLatch(1)
        val finished = CountDownLatch(1)
        var persisted = WidgetTraffic()
        val periodic = FutureTask {
            traffic.record(1, WidgetTraffic(download = 10)) {
                writing.countDown()
                assertTrue(allowWrite.await(5, TimeUnit.SECONDS))
                persisted = it
            }
        }
        val terminal = FutureTask {
            finishing.countDown()
            traffic.record(1, WidgetTraffic(download = 20), terminal = true) {
                persisted = it
                finished.countDown()
            }
        }
        Thread(periodic).start()
        try {
            assertTrue(writing.await(5, TimeUnit.SECONDS))
            Thread(terminal).start()
            assertTrue(finishing.await(5, TimeUnit.SECONDS))
            assertFalse(finished.await(100, TimeUnit.MILLISECONDS))
        } finally {
            allowWrite.countDown()
        }
        periodic.get(5, TimeUnit.SECONDS)
        terminal.get(5, TimeUnit.SECONDS)
        assertEquals(WidgetTraffic(download = 20), persisted)
    }

    @Test fun widgetBytesMatchTheAppFormat() {
        assertEquals(listOf("812 B", "1.50 KB", "12.3 MB", "512 GB"),
            listOf(812L, 1536L, 12_900_000L, 549_755_813_888L).map(::quickBytes))
    }

    @Test fun widgetConnectionCountsFitTheCompactCells() {
        assertEquals(listOf("0", "1023", "25.4K", "1.87M"),
            listOf(0L, 1_023L, 25_400L, 1_870_000L).map(::quickCount))
    }
}
