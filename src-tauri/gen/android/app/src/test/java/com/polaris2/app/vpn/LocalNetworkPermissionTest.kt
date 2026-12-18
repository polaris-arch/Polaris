package com.polaris2.app.vpn

import org.junit.Assert.*
import org.junit.Test

class LocalNetworkPermissionTest {
    @Test fun requestsOnlyOnAndroid17AndAboveWhenNotGranted() {
        assertTrue(needsLocalNetworkPermission(37, false))
        assertTrue(needsLocalNetworkPermission(38, false))
        assertFalse(needsLocalNetworkPermission(36, false))
        assertFalse(needsLocalNetworkPermission(37, true))
    }

    @Test fun noticeStaysDismissedUntilGrantedThenReturnsWhenRevoked() {
        // Denied: shown until the user taps 「知道了」, then hidden on later asks.
        assertEquals(false to true, localNetworkNotice(needed = true, dismissed = false, dismissing = false))
        assertEquals(true to false, localNetworkNotice(needed = true, dismissed = false, dismissing = true))
        assertEquals(true to false, localNetworkNotice(needed = true, dismissed = true, dismissing = false))
        // Granted: hidden and the dismissal is cleared, so a later revocation shows it again.
        assertEquals(false to false, localNetworkNotice(needed = false, dismissed = true, dismissing = false))
        assertEquals(false to true, localNetworkNotice(needed = true, dismissed = false, dismissing = false))
    }
}
