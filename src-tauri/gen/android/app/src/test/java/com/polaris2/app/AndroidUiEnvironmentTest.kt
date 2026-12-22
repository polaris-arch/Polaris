package com.polaris2.app

import android.content.res.Configuration
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AndroidUiEnvironmentTest {
    @Test fun resourceNightModeIgnoresUnrelatedUiModeBits() {
        assertTrue(AndroidUiEnvironment.isResourceDark(Configuration.UI_MODE_NIGHT_YES or Configuration.UI_MODE_TYPE_DESK))
        assertFalse(AndroidUiEnvironment.isResourceDark(Configuration.UI_MODE_NIGHT_NO or Configuration.UI_MODE_TYPE_CAR))
        assertFalse(AndroidUiEnvironment.isResourceDark(Configuration.UI_MODE_NIGHT_UNDEFINED))
    }

    @Test fun onlyAConfirmedUnsecuredDeviceKeepsTheLegacyReplyFalse() {
        assertEquals(AndroidScreenLockSupport.Secured, AndroidScreenLockSupport.fromFramework(true))
        assertEquals(AndroidScreenLockSupport.Unsecured, AndroidScreenLockSupport.fromFramework(false))
        assertEquals(AndroidScreenLockSupport.Unknown, AndroidScreenLockSupport.fromFramework(null))
        for (value in listOf(true, false, null)) {
            assertEquals(value != false, AndroidScreenLockSupport.fromFramework(value).legacySecure)
        }
    }
}
