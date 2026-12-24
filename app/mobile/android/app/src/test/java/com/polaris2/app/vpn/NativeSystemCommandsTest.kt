package com.polaris2.app.vpn

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class NativeSystemCommandsTest {
    @InvokeArg
    internal class Args {
        var enabled: Boolean = false
        lateinit var name: String
    }

    internal class Receiver {
        var pending: NativeCommandRequest? = null

        @Command
        fun defer(invoke: NativeCommandRequest) {
            val args = invoke.parseArgs(Args::class.java)
            require(args.name == "fixture" && args.enabled)
            pending = invoke
        }

        @Command
        fun accepted(invoke: NativeCommandRequest) = invoke.resolve()

        fun wrong(invoke: NativeCommandRequest) = invoke.resolve()
    }

    @Test fun deliversTheSameDeferredReplyOnTheOriginalInvocation() {
        val receiver = Receiver()
        val transport = NativeSystemCommands(receiver)
        val replies = mutableListOf<Pair<String?, String?>>()
        transport.dispatch("defer", """{"enabled":true,"name":"fixture","newField":7}""") { success, error ->
            replies.add(success to error)
        }
        assertEquals(0, replies.size)
        checkNotNull(receiver.pending).resolve(JSONObject().put("owner", "fixture"))
        assertEquals("fixture", JSONObject(replies.single().first!!).getString("owner"))
        assertNull(replies.single().second)
    }

    @Test fun preservesSuccessfulNullAndCodedRejection() {
        val receiver = Receiver()
        val transport = NativeSystemCommands(receiver)
        val replies = mutableListOf<Pair<String?, String?>>()
        val reply = { success: String?, error: String? -> replies.add(success to error); Unit }
        transport.dispatch("accepted", "null", reply)
        transport.dispatch("defer", """{"enabled":true,"name":"fixture"}""", reply)
        checkNotNull(receiver.pending).reject("Operation failed", "EXACT_FAILURE")
        assertEquals("null" to null, replies[0])
        assertNull(replies[1].first)
        assertEquals("EXACT_FAILURE", JSONObject(replies[1].second!!).getString("code"))
    }

    @Test fun rejectsANameOutsideTheWhitelistAndInvalidPrimitiveInput() {
        val receiver = Receiver()
        val transport = NativeSystemCommands(receiver)
        val replies = mutableListOf<Pair<String?, String?>>()
        val reply = { success: String?, error: String? -> replies.add(success to error); Unit }
        transport.dispatch("wrong", "{}", reply)
        transport.dispatch("defer", """{"enabled":null,"name":"fixture"}""", reply)
        assertNull(receiver.pending)
        for ((success, error) in replies) {
            assertNull(success)
            assertNotNull(error)
        }
        assertEquals(2, replies.size)
    }
}
