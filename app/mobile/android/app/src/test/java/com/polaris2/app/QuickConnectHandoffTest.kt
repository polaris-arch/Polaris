package com.polaris2.app

import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

class QuickConnectHandoffTest {
    private val handoff = QuickConnectHandoff<Any>()
    private val current = Any()
    private val receipt = QuickConnectHandoff.Receipt.ConnectRequested

    @Test fun coldRequestSurvivesUntilFirstReadyRenderer() {
        assertNull(handoff.request())
        assertNull(handoff.takeWhenReady(current))
        handoff.bind(current)
        assertEquals(receipt, handoff.takeWhenReady(current))
        assertNull(handoff.takeWhenReady(current))
    }

    @Test fun readyWithoutAcceptedRequestDoesNotInventConnect() {
        handoff.bind(current)
        assertNull(handoff.takeWhenReady(current))
    }

    @Test fun foregroundReentryWakesCurrentRendererAndRetainsOnePendingSlot() {
        handoff.bind(current)
        assertSame(current, handoff.request())
        assertSame(current, handoff.request())
        assertEquals(receipt, handoff.takeWhenReady(current))
        assertNull(handoff.takeWhenReady(current))
        assertSame(current, handoff.request())
        assertEquals(receipt, handoff.takeWhenReady(current))
    }

    @Test fun replacementRejectsEvenEqualRetiredRendererWithoutDrainingRequest() {
        data class Renderer(val label: String)
        val old = Renderer("home")
        val next = Renderer("home")
        val handoff = QuickConnectHandoff<Renderer>()
        handoff.bind(old)
        assertSame(old, handoff.request())
        handoff.bind(next)
        assertNull(handoff.takeWhenReady(old))
        assertEquals(receipt, handoff.takeWhenReady(next))
    }

    @Test fun closingActivityDoesNotReplayIntoRecreationOrAcceptLateCallbacks() {
        handoff.bind(current)
        handoff.request()
        handoff.close()
        handoff.bind(current)
        assertNull(handoff.request())
        assertNull(handoff.takeWhenReady(current))
        val recreated = QuickConnectHandoff<Any>()
        recreated.bind(current)
        assertNull(recreated.takeWhenReady(current))
    }

    @Test fun configurationReplacementKeepsOneAcceptedRequestForTheNewWindow() {
        val handoff = QuickConnectHandoff<Any>()
        val original = Any()
        val replacement = Any()
        handoff.bind(original)
        handoff.request()
        handoff.unbind(original)
        assertNull(handoff.takeWhenReady(original))
        handoff.bind(replacement)
        handoff.unbind(original)
        assertEquals(QuickConnectHandoff.Receipt.ConnectRequested, handoff.takeWhenReady(replacement))
        assertNull(handoff.takeWhenReady(replacement))
    }

    @Test fun duplicateReadyCallbacksCanConsumeAtMostOnce() {
        handoff.bind(current)
        handoff.request()
        val go = CountDownLatch(1)
        val delivered = AtomicInteger()
        val callbacks = List(8) {
            Thread {
                go.await()
                if (handoff.takeWhenReady(current) == receipt) delivered.incrementAndGet()
            }.apply { start() }
        }
        go.countDown()
        callbacks.forEach(Thread::join)
        assertEquals(1, delivered.get())
    }
}
