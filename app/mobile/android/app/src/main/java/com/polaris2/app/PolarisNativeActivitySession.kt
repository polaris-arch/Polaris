package com.polaris2.app

import androidx.lifecycle.ViewModel
import com.polaris2.app.vpn.MainKernelAttemptRegistry
import com.polaris2.app.vpn.NativeCommandRequest
import com.polaris2.app.vpn.VpnPermissionResultOwner
import java.util.UUID
import java.util.concurrent.atomic.AtomicReference

internal class PolarisNativeActivitySession : ViewModel() {
    val quickConnect = QuickConnectHandoff<PolarisNativeActivity>()
    private val taildropNotification = AtomicReference<TaildropNotification?>()

    private fun TaildropNotification.isCurrent() =
        MainKernelAttemptRegistry.exactStatus(owner).state == "Busy"

    fun offerTaildrop(notification: TaildropNotification) {
        // An old notification may still be visible while a new click waits for unlock.
        if (notification.isCurrent()) taildropNotification.set(notification)
    }

    fun pendingTaildrop(): TaildropNotification? {
        val notification = taildropNotification.get() ?: return null
        if (notification.isCurrent()) return notification
        taildropNotification.compareAndSet(notification, null)
        return null
    }

    fun completeTaildrop(receipt: String) {
        val notification = taildropNotification.get() ?: return
        if (notification.receipt == receipt) taildropNotification.compareAndSet(notification, null)
    }

    // Android retains the launcher identity only with the original window session.
    val vpnPermissionResults = VpnPermissionResultOwner<NativeCommandRequest>()
    val vpnPermissionRegistryKey = "polaris.vpn.${UUID.randomUUID()}"

    // The ActivityResultRegistry request survives configuration changes. Keep its
    // alert in the same retained window session until the result arrives.
    var pendingOptionalAlert: AndroidOptionalNotifications.Alert? = null

    fun finishOptionalNotification(granted: Boolean): AndroidOptionalNotifications.Alert? {
        val alert = pendingOptionalAlert
        pendingOptionalAlert = null
        return if (granted) alert else null
    }

    override fun onCleared() {
        quickConnect.close()
        taildropNotification.set(null)
        pendingOptionalAlert = null
    }
}
