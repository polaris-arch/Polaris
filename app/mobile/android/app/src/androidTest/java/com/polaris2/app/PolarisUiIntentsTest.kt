package com.polaris2.app

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import com.polaris2.app.vpn.MainKernelExactTarget
import com.polaris2.app.vpn.QuickControls
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

/** Framework Intent fields only: does not start an Activity or the VPN. */
class PolarisUiIntentsTest {
    @Test fun explicitEntriesTargetTheSameProductUiWithoutAuthorizingConnect() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val uri = Uri.parse("sing-box:taildrop?endpoint=Rack%20%2B%20%E4%B8%9C%2F%E4%BA%AC%3F%26%3D")
        val owner = MainKernelExactTarget("fixture-run", "fixture-birth")
        val launch = PolarisUiIntents.launcher(context)
        val foreground = PolarisUiIntents.foreground(context)
        val notification = PolarisUiIntents.notificationView(context, uri, owner)

        assertEquals(context.packageName, launch.component?.packageName)
        assertEquals(PolarisNativeActivity::class.java.name, launch.component?.className)
        assertEquals(launch.component, foreground.component)
        assertEquals(launch.component, notification.component)
        assertEquals(Intent.FLAG_ACTIVITY_NEW_TASK, launch.flags)
        assertEquals(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT, foreground.flags)
        assertEquals(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT, notification.flags)
        assertEquals(Intent.ACTION_VIEW, notification.action)
        assertEquals(uri, notification.data)
        assertEquals(
            TaildropNotification("Rack + 东/京?&=", owner),
            PolarisUiIntents.taildropNotification(notification),
        )
        assertNull(foreground.action)
        assertNull(foreground.data)
        assertNull(launch.extras)
        assertNull(foreground.extras)
        listOf(launch, foreground, notification).forEach {
            assertFalse(QuickControls.isConnectRequest(it))
        }
    }

    @Test fun onlyTheInternalTaildropIntentCarriesAnInboxTarget() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val owner = MainKernelExactTarget("fixture-run", "fixture-birth")
        val uri = Uri.parse("sing-box:taildrop?endpoint=Rack")
        val notification = PolarisUiIntents.notificationView(context, uri, owner)
        val alias = Intent(notification).setClassName(context, "com.polaris2.app.MainActivity")
        val noOwner = Intent(notification).replaceExtras(null as Bundle?)
        assertNull(PolarisUiIntents.taildropNotification(alias))
        assertNull(PolarisUiIntents.taildropNotification(noOwner))
        assertNull(PolarisUiIntents.taildropNotification(Intent(notification).setData(Uri.parse("https://example.com/"))))
        assertNull(PolarisUiIntents.taildropNotification(Intent(notification).setData(Uri.parse("$uri&endpoint=Other"))))
    }
}
