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
}
