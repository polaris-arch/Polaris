package com.polaris2.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class WifiScenePermissionTransportTest {
    private class Host : WifiScenePermissionHost {
        val pending = mutableListOf<(Boolean) -> Unit>()
        override fun requestWifiScenePermission(complete: (Boolean) -> Unit) {
            pending.add(complete)
        }
    }

    @Test fun existingGrantStillRereadsSameOriginAfterRefresh() {
        val origin = Host()
        val trace = mutableListOf<String>()
        val replies = mutableListOf<Boolean>()
        val transport = WifiScenePermissionTransport<Any>(
            readPermission = {
                assertTrue(it === origin)
                (trace.isEmpty()).also { trace.add("read") }
            },
            isResumed = { error("existing grant must not depend on Activity lifecycle") },
            onAlreadyGranted = { trace.add("refresh") },
        )
        transport.request(origin) { replies.add(it) }
        assertEquals(listOf("read", "refresh", "read"), trace)
        assertEquals(listOf(false), replies)
        assertTrue(origin.pending.isEmpty())
    }

    @Test fun incompatibleWindowCannotRequestOrConsultLifecycle() {
        val origin = Any()
        val replies = mutableListOf<Boolean>()
        val transport = WifiScenePermissionTransport<Any>(
            readPermission = { assertTrue(it === origin); false },
            isResumed = { error("incompatible Activity must not consult lifecycle") },
            onAlreadyGranted = { error("not granted") },
        )
        transport.request(origin) { replies.add(it) }
        assertEquals(listOf(false), replies)
    }

    @Test fun backgroundCompatibleWindowDoesNotPrompt() {
        val origin = Host()
        val replies = mutableListOf<Boolean>()
        val transport = WifiScenePermissionTransport<Any>(
            readPermission = { assertTrue(it === origin); false },
            isResumed = { assertTrue(it === origin); false },
            onAlreadyGranted = { error("not granted") },
        )
        transport.request(origin) { replies.add(it) }
        assertEquals(listOf(false), replies)
        assertTrue(origin.pending.isEmpty())
    }

    @Test fun foregroundUsesOnlyTheCapturedHostsOriginalAsyncReply() {
        val origin = Host()
        val successor = Host()
        val replies = mutableListOf<Boolean>()
        var current: Host = origin
        val transport = WifiScenePermissionTransport<Any>(
            readPermission = { assertTrue(it === origin); false },
            isResumed = { assertTrue(it === current); true },
            onAlreadyGranted = { error("not granted") },
        )
        transport.request(origin) { replies.add(it) }
        assertTrue(replies.isEmpty())
        assertEquals(1, origin.pending.size)
        current = successor
        origin.pending.single().invoke(true)
        assertEquals(listOf(true), replies)
        assertTrue(current.pending.isEmpty())
    }
}
