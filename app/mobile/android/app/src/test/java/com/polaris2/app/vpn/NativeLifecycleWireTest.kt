package com.polaris2.app.vpn

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class NativeLifecycleWireTest {
    @Test fun preservesEachProcessReceiptEnvelope() {
        val target = MainKernelExactTarget("run-fixture", "birth-fixture")
        val sent = mutableListOf<String>()
        val sink = nativeLifecycleSink { sent.add(it) }
        sink.send(AndroidLifecycleNotice.SystemStartChanged)
        sink.send(AndroidLifecycleNotice.SetRouting("rule"))
        for (state in AndroidLifecycleNotice.Terminal.TerminalState.entries) {
            sink.send(AndroidLifecycleNotice.Terminal(target, state))
        }
        assertEquals(4, sent.size)
        assertEquals("\"systemStartChanged\"", sent[0])
        assertEquals("rule", JSONObject(sent[1]).getString("setRouting"))
        for ((index, state) in listOf("unavailable", "closed").withIndex()) {
            val terminal = JSONObject(sent[index + 2])
            assertEquals(setOf("runId", "birthNonce", "state"), terminal.keys().asSequence().toSet())
            assertEquals(target.runId, terminal.getString("runId"))
            assertEquals(target.birthNonce, terminal.getString("birthNonce"))
            assertEquals(state, terminal.getString("state"))
        }
    }

}
