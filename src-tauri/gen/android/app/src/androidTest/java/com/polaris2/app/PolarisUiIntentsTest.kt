package com.polaris2.app

import android.content.ClipData
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Framework Intent fields only: does not start an Activity or the VPN. */
class PolarisUiIntentsTest {
    @Test fun explicitEntriesTargetTheSameProductUiWithoutAuthorizingConnect() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val uri = Uri.parse("polaris-fixture://event/path%2Fkeep?q=%2B")
        val launch = PolarisUiIntents.launcher(context)
        val foreground = PolarisUiIntents.foreground(context)
        val notification = PolarisUiIntents.notificationView(context, uri)

        assertEquals(context.packageName, launch.component?.packageName)
        assertEquals(MainActivity::class.java.name, launch.component?.className)
        assertEquals(launch.component, foreground.component)
        assertEquals(launch.component, notification.component)
        assertEquals(Intent.FLAG_ACTIVITY_NEW_TASK, launch.flags)
        assertEquals(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT, foreground.flags)
        assertEquals(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT, notification.flags)
        assertEquals(Intent.ACTION_VIEW, notification.action)
        assertEquals(uri, notification.data)
        assertNull(foreground.action)
        assertNull(foreground.data)
        listOf(launch, foreground, notification).forEach { assertNull(it.extras) }
        assertTrue(PolarisUiIntents.isPlainLauncherReentry(launch))
        assertFalse(PolarisUiIntents.isPlainLauncherReentry(foreground))
        assertFalse(PolarisUiIntents.isPlainLauncherReentry(notification))
    }

    @Test fun onlyOneLauncherCategoryAndEmptyPayloadAreAnOrdinaryReentry() {
        fun launcher(category: String = Intent.CATEGORY_LAUNCHER) =
            Intent(Intent.ACTION_MAIN).addCategory(category)
        assertTrue(PolarisUiIntents.isPlainLauncherReentry(launcher()))
        assertTrue(PolarisUiIntents.isPlainLauncherReentry(launcher(Intent.CATEGORY_LEANBACK_LAUNCHER)))
        assertTrue(PolarisUiIntents.isPlainLauncherReentry(launcher().replaceExtras(Bundle.EMPTY)))
        val payloads = listOf(
            launcher().addCategory(Intent.CATEGORY_LEANBACK_LAUNCHER),
            launcher(Intent.CATEGORY_DEFAULT),
            launcher().setData(Uri.parse("polaris-fixture://event")),
            launcher().setType("text/plain"),
            launcher().apply { clipData = ClipData.newPlainText("fixture", "kept") },
            launcher().apply { selector = Intent(Intent.ACTION_VIEW) },
            launcher().putExtra("notification", "kept"),
            launcher().setAction(Intent.ACTION_VIEW),
            Intent(Intent.ACTION_MAIN),
        )
        assertTrue(payloads.none(PolarisUiIntents::isPlainLauncherReentry))
    }
}
