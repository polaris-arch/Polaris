package com.polaris2.app

import org.junit.Assert.assertEquals
import org.junit.Test

class WifiScenePermissionResultTest {
    @Test fun duplicateReadsTheOsAgainButCannotReplaceTheOriginalReply() {
        val owner = WifiScenePermissionResult()
        val receipts = mutableListOf<Pair<String, Boolean>>()
        val register = { id: String -> { granted: Boolean -> receipts.add(id to granted); Unit } }
        var launches = 0

        owner.request(register("first"), readPermission = { error("not a duplicate") }) { launches++ }
        owner.request(register("second"), readPermission = { false }) { error("duplicate launch") }
        owner.request(register("third"), readPermission = { true }) { error("duplicate launch") }
        assertEquals(listOf("second" to false, "third" to true), receipts)
        owner.finish(true)
        owner.finish(false)
        assertEquals(listOf("second" to false, "third" to true, "first" to true), receipts)
        assertEquals(1, launches)
    }

    @Test fun launcherRefusalReportsOnceAndAllowsASecondRequest() {
        val owner = WifiScenePermissionResult()
        val receipts = mutableListOf<Boolean>()
        owner.request({ receipts.add(it) }, readPermission = { true }) { error("launcher unavailable") }
        assertEquals(listOf(false), receipts)
        owner.request({ receipts.add(it) }, readPermission = { error("request still pending") }) {}
        owner.finish(true)
        assertEquals(listOf(false, true), receipts)
    }

    @Test fun completionRetiresTheFirstRequestBeforeInvokingReentrantCallback() {
        val owner = WifiScenePermissionResult()
        val receipts = mutableListOf<Pair<String, Boolean>>()
        owner.request({ first ->
            receipts.add("first" to first)
            owner.request({ next -> receipts.add("next" to next) }, readPermission = { error("first still held") }) {}
        }, readPermission = { false }) {
            owner.finish(true)
            error("late failure from original launcher")
        }
        assertEquals(listOf("first" to true), receipts)
        owner.finish(false)
        assertEquals(listOf("first" to true, "next" to false), receipts)
    }

    @Test fun destroyingOldActivityDoesNotAnswerNewActivity() {
        val previous = WifiScenePermissionResult()
        val current = WifiScenePermissionResult()
        val receipts = mutableListOf<Pair<String, Boolean>>()
        previous.request({ receipts.add("previous" to it) }, readPermission = { false }) {}
        current.request({ receipts.add("current" to it) }, readPermission = { false }) {}

        previous.finish(false)
        previous.finish(true)
        assertEquals(listOf("previous" to false), receipts)
        current.finish(true)
        assertEquals(listOf("previous" to false, "current" to true), receipts)
    }
}
