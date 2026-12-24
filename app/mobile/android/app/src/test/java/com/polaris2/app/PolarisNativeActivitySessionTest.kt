package com.polaris2.app

import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.ViewModelStore
import com.polaris2.app.vpn.MainKernelAttempt
import com.polaris2.app.vpn.MainKernelAttemptRegistry
import com.polaris2.app.vpn.MainKernelExactTarget
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

class PolarisNativeActivitySessionTest {
    @Test fun staleTaildropClickAndLateAcknowledgementKeepThePendingInbox() {
        val session = PolarisNativeActivitySession()
        val attempt = MainKernelAttempt<Unit>()
        val owner = MainKernelExactTarget(attempt.runId, attempt.birthNonce)
        val current = TaildropNotification("Inbox", owner)
        val stale = TaildropNotification("Inbox", owner.copy(birthNonce = "previous"))
        check(MainKernelAttemptRegistry.claim(attempt))
        try {
            session.offerTaildrop(current)
            session.offerTaildrop(stale)
            assertSame(current, session.pendingTaildrop())
            val replacement = TaildropNotification("Inbox", owner)
            session.offerTaildrop(replacement)
            session.completeTaildrop(current.receipt)
            assertSame(replacement, session.pendingTaildrop())
            session.completeTaildrop(replacement.receipt)
            assertNull(session.pendingTaildrop())
            session.offerTaildrop(current)
        } finally {
            attempt.skipPreparation()
            check(MainKernelAttemptRegistry.abandon(attempt))
        }
        assertNull(session.pendingTaildrop())
    }

    @Test fun replacementWindowDeliversThePendingAlertExactlyOnce() {
        val store = ViewModelStore()
        val original = ViewModelProvider.create(store)[PolarisNativeActivitySession::class.java]
        val alert = AndroidOptionalNotifications.Alert(1, "Fixture title", "Fixture body")
        original.pendingOptionalAlert = alert

        val replacement = ViewModelProvider.create(store)[PolarisNativeActivitySession::class.java]
        assertSame(alert, replacement.finishOptionalNotification(granted = true))
        assertNull(replacement.finishOptionalNotification(granted = true))
        store.clear()
    }

    @Test fun deniedOrRetiredPermissionCannotDeliverAnAlertLater() {
        val store = ViewModelStore()
        val session = ViewModelProvider.create(store)[PolarisNativeActivitySession::class.java]
        val alert = AndroidOptionalNotifications.Alert(1, "Fixture title", "Fixture body")

        session.pendingOptionalAlert = alert
        assertNull(session.finishOptionalNotification(granted = false))
        assertNull(session.finishOptionalNotification(granted = true))

        session.pendingOptionalAlert = alert
        store.clear()
        assertNull(session.finishOptionalNotification(granted = true))
        val next = ViewModelProvider.create(store)[PolarisNativeActivitySession::class.java]
        assertNull(next.finishOptionalNotification(granted = true))
    }
}
