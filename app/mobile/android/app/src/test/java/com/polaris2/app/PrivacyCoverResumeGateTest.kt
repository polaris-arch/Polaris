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
        assertTrue(gate.acceptFrame(1, 1))
        gate.finishPendingDraws()
        gate.finishAfterFrame(1) { completed.add(3) }
        assertEquals(listOf(1, 2, 3), completed)
        gate.invalidate()
        assertEquals(3, completed.size)
    }

    @Test fun aPortraitReceiptCannotFinishALandscapeRedraw() {
        val gate = PrivacyCoverResumeGate()
        gate.begin()
        assertTrue(gate.acceptFrame(1, 1))
        var finished = false
        gate.finishAfterFrame(2) { finished = true }
        assertFalse(gate.acceptFrame(1, null))
        assertFalse(gate.acceptFrame(1, 2))
        assertFalse(finished)
        assertTrue(gate.acceptFrame(2, 2))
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

    @Test fun currentResumeTicketKeepsTheLegacySequence() {
        val gate = PrivacyCoverResumeGate()
        assertEquals(0, gate.legacySequence)
        gate.invalidate() // onStop before the first covered resume
        val ticket = gate.begin()
        assertEquals(2, ticket.legacySequence)
        assertEquals(ticket.legacySequence, gate.legacySequence)
        assertTrue(gate.admits(ticket))
    }

    @Test fun stopInvalidatesBothTheOldTicketAndItsWireSequence() {
        val gate = PrivacyCoverResumeGate()
        val previous = gate.begin()
        gate.invalidate()
        assertFalse(gate.admits(previous))
        assertEquals(previous.legacySequence + 1, gate.legacySequence)
        val next = gate.begin()
        assertFalse(gate.admits(previous))
        assertTrue(gate.admits(next))
    }

    @Test fun repeatedResumeSupersedesThePriorTicket() {
        val gate = PrivacyCoverResumeGate()
        val previous = gate.begin()
        val next = gate.begin()
        assertEquals(previous.legacySequence + 1, next.legacySequence)
        assertFalse(gate.admits(previous))
        assertTrue(gate.admits(next))
    }

    @Test fun equalWireSequencesCannotMoveTypedTicketsBetweenWindows() {
        val first = PrivacyCoverResumeGate()
        val second = PrivacyCoverResumeGate()
        val a = first.begin()
        val b = second.begin()
        assertEquals(a.legacySequence, b.legacySequence)
        assertFalse(first.admits(b))
        assertFalse(second.admits(a))
        assertTrue(first.admits(a))
        assertTrue(second.admits(b))
    }
}
