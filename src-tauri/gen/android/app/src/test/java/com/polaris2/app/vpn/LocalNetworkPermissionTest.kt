package com.polaris2.app.vpn

import com.polaris2.app.LocalNetworkPermission
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LocalNetworkPermissionTest {
    @Test fun requestsOnlyOnAndroid17AndAboveWhenNotGranted() {
        for (sdk in 26..40) {
            assertEquals("SDK $sdk without grant", sdk >= 37, LocalNetworkPermission.needsPermission(sdk, false))
            assertFalse("SDK $sdk with grant", LocalNetworkPermission.needsPermission(sdk, true))
        }
    }

    @Test fun persistsTheFormerDismissalAndVisibilityForEveryInput() {
        for (needed in listOf(false, true)) {
            for (dismissed in listOf(false, true)) {
                for (dismissing in listOf(false, true)) {
                    val oldDismissed = needed && (dismissed || dismissing)
                    val oldShow = needed && !oldDismissed
                    val notice = LocalNetworkPermission.notice(needed, dismissed, dismissing)
                    assertEquals(oldDismissed, notice.dismissed)
                    for (asking in listOf(false, true)) {
                        assertEquals(oldShow && !asking, notice.isVisible(asking))
                    }
                }
            }
        }
    }

    @Test fun dismissGrantAndRevokeDoNotCreateAnotherStateOwner() {
        val first = LocalNetworkPermission.notice(needed = true, dismissed = false, dismissing = false)
        assertFalse(first.isVisible(promptInFlight = true))
        assertTrue(first.isVisible(promptInFlight = false))

        val dismissed = LocalNetworkPermission.notice(needed = true, dismissed = first.dismissed, dismissing = true)
        assertTrue(dismissed.dismissed)
        assertFalse(dismissed.isVisible(promptInFlight = false))

        val granted = LocalNetworkPermission.notice(needed = false, dismissed = dismissed.dismissed, dismissing = false)
        assertFalse(granted.dismissed)
        assertFalse(granted.isVisible(promptInFlight = false))

        val revoked = LocalNetworkPermission.notice(needed = true, dismissed = granted.dismissed, dismissing = false)
        assertTrue(revoked.isVisible(promptInFlight = false))
    }
}
