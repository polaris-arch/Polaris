package com.polaris2.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PrivacyCoverResumeGateTest {
    @Test fun firstFrameReleasesAllRedrawsOnceAndLaterRedrawsFinishImmediately() {
        val gate = PrivacyCoverResumeGate()
        val completed = mutableListOf<Int>()
        gate.begin()
        gate.finishAfterFrame(null) { completed.add(1) }
        gate.finishAfterFrame(1) { completed.add(2) }
        assertTrue(completed.isEmpty())
        assertTrue(gate.acceptFrame(gate.ticket, 1, 1))
        gate.finishPendingDraws()
        gate.finishAfterFrame(1) { completed.add(3) }
        assertEquals(listOf(1, 2, 3), completed)
        gate.invalidate()
        assertEquals(3, completed.size)
    }

    @Test fun aPortraitReceiptCannotFinishALandscapeRedraw() {
        val gate = PrivacyCoverResumeGate()
        gate.begin()
        assertTrue(gate.acceptFrame(gate.ticket, 1, 1))
        var finished = false
        gate.finishAfterFrame(2) { finished = true }
        assertFalse(gate.acceptFrame(gate.ticket, 1, null))
        assertFalse(gate.acceptFrame(gate.ticket, 1, 2))
        assertFalse(finished)
        assertTrue(gate.acceptFrame(gate.ticket, 2, 2))
        gate.finishPendingDraws()
        assertTrue(finished)
    }

    @Test fun canceledOrReplacedResumeCannotLeaveAndroidWaitingForAnOldSurface() {
        val gate = PrivacyCoverResumeGate()
        var finished = 0
        gate.begin()
        gate.finishAfterFrame(null) { finished++ }
        gate.invalidate()
        assertEquals(1, finished)
        gate.finishAfterFrame(null) { finished++ }
        assertEquals(2, finished)
        gate.begin()
        gate.finishAfterFrame(null) { finished++ }
        gate.begin()
        assertEquals(3, finished)
        gate.finishAfterFrame(null) { finished++ }
        gate.finishPendingDraws()
        gate.finishPendingDraws()
        assertEquals(4, finished)
    }

    @Test fun sameViewportCannotAcceptAnEarlierResumeOrPausedFrame() {
        val gate = PrivacyCoverResumeGate()
        gate.begin()
        val previous = gate.ticket
        gate.invalidate()
        assertFalse(gate.acceptFrame(previous, 1, 1))
        assertFalse(gate.acceptFrame(gate.ticket, 1, 1))
        gate.begin()
        var completed = false
        assertFalse(gate.acceptFrame(previous, 1, 1))
        gate.finishAfterFrame(1) { completed = true }
        assertFalse(completed)
        assertTrue(gate.acceptFrame(gate.ticket, 1, 1))
        gate.finishPendingDraws()
        assertTrue(completed)
    }

    @Test fun repeatedResumeSupersedesThePriorFrame() {
        val gate = PrivacyCoverResumeGate()
        gate.begin()
        val previous = gate.ticket
        gate.begin()
        assertFalse(gate.acceptFrame(previous, 1, 1))
        assertTrue(gate.acceptFrame(gate.ticket, 1, 1))
    }
}
