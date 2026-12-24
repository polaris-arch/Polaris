package com.polaris2.app.vpn

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.polaris2.app.R
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class DebugDiagnosticsLocaleTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext

    @Test
    fun reportLanguageOverridesTheDeviceLocaleWithoutChangingIt() {
        val original = context.resources.configuration.locales.toLanguageTags()
        val simplified = DebugDiagnostics.reportCopy(context, "zh-Hans")
        val traditional = DebugDiagnostics.reportCopy(context, "zh-Hant")

        assertEquals("设备：Acme Model；ABI：arm64-v8a",
            simplified.getString(R.string.android_diagnostic_device, "Acme", "Model", "arm64-v8a"))
        assertEquals("裝置：Acme Model；ABI：arm64-v8a",
            traditional.getString(R.string.android_diagnostic_device, "Acme", "Model", "arm64-v8a"))
        assertEquals(original, context.resources.configuration.locales.toLanguageTags())
    }

    @Test
    fun unsupportedAndOmittedReportLanguagesUseEnglish() {
        for (tag in listOf(null, "en-US", "ru-RU", "fa-IR")) {
            val report = DebugDiagnostics.reportCopy(context, tag)
            assertEquals("Exit records unavailable: IOException",
                report.getString(R.string.android_diagnostic_exit_unavailable, "IOException"))
        }
    }
}
