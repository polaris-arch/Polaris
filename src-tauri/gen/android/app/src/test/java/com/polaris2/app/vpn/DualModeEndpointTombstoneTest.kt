package com.polaris2.app.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.fail
import org.junit.Test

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

    @Test fun trafficTotalCountsEachCoreOnce() {
        val traffic = TrafficTotal(100L to 10L)
        traffic.onReading(40, 4)
        traffic.onReading(50, 5)
        assertEquals(150L to 15L, traffic.value)
        traffic.onReading(3, 1) // 同一次连接里内核重建，从零计起
        assertEquals(153L to 16L, traffic.value)
        // 进程被杀后接着存盘的总数算
        val next = TrafficTotal(traffic.value)
        assertEquals(153L to 16L, next.value)
        next.onNewCore()
        next.onReading(7, 2)
        next.onNewCore()
        next.onReading(9, 3) // 比上一个内核大，也是新的一次
        assertEquals(169L to 21L, next.value)
    }

    @Test fun widgetBytesMatchTheAppFormat() {
        assertEquals(listOf("812 B", "1.50 KB", "12.3 MB", "512 GB"),
            listOf(812L, 1536L, 12_900_000L, 549_755_813_888L).map(::quickBytes))
    }
}
