package com.polaris2.app

import org.junit.Assert.assertEquals
import org.junit.Test

class AndroidAppearancePreferencesTest {
    @Test fun releaseAndDebugKeepTheFullLegacyActivityName() {
        for (installedPackage in listOf("com.polarisarch.polaris", "com.polarisarch.polaris.debug")) {
            assertEquals("com.polaris2.app.MainActivity", AndroidAppearancePreferences.legacyFileName(installedPackage))
        }
    }

    @Test fun packageRemovalRequiresTheSamePrefixAndAComponentSeparator() {
        assertEquals("MainActivity", AndroidAppearancePreferences.legacyFileName("com.polaris2.app"))
        assertEquals("com.polaris2.app.MainActivity", AndroidAppearancePreferences.legacyFileName("com.polaris2.ap"))
    }
}
