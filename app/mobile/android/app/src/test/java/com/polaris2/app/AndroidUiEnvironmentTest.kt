package com.polaris2.app

import android.content.res.Configuration
import android.view.Surface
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

    @Test fun portraitBottomUsesDisplayRotationOnlyForLandscapeWindows() {
        // Window orientation, not a narrow rendering surface or physical aspect ratio,
        // controls whether the portrait bottom side exists.
        val window = FoldWindow(FoldBounds(10, 20, 350, 900), displayId = 2, rotation = null)
        val rotations = listOf(null, Surface.ROTATION_0, Surface.ROTATION_90, Surface.ROTATION_180, Surface.ROTATION_270, -1)
        for (rotation in rotations) {
            val current = window.copy(rotation = rotation)
            val landscapeSide = when (rotation) {
                Surface.ROTATION_90 -> AndroidPortraitBottomSide.Right
                Surface.ROTATION_270 -> AndroidPortraitBottomSide.Left
                else -> null
            }
            assertEquals(landscapeSide, AndroidUiEnvironment.portraitBottomSide(current, Configuration.ORIENTATION_LANDSCAPE))
            assertEquals(null, AndroidUiEnvironment.portraitBottomSide(current, Configuration.ORIENTATION_PORTRAIT))
            assertEquals(null, AndroidUiEnvironment.portraitBottomSide(current, Configuration.ORIENTATION_UNDEFINED))
        }
    }

    @Test fun unfoldedWindowKeepsTheRailInBothOrientations() {
        fun rail(width: Int, height: Int, split: Boolean = false) =
            AndroidUiEnvironment.prefersSideNavigation(
                FoldWindow(FoldBounds(0, 0, width, height), displayId = 0, rotation = null),
                density = 390f / 160f, multiWindow = split,
            )
        assertTrue(rail(2152, 2076))
        assertTrue(rail(2076, 2152))
        assertTrue(rail(2424, 1080))
        assertFalse(rail(1080, 2424))
        assertFalse(rail(2076, 2152, split = true))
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
