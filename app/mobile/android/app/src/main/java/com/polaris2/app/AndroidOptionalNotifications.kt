package com.polaris2.app

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.util.Log

/** User-configured alerts. The VPN foreground notification has its own channel and lifecycle. */
internal object AndroidOptionalNotifications {
    private const val TAG = "PolarisOptionalAlerts"
    private const val CHANNEL_ID = "default"
    private const val OPTIONAL_ALERT_ACTION = 39500
    data class Alert(val id: Int, val title: String, val body: String)

    fun hasPermission(context: Context): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED

    fun post(context: Context, alert: Alert) {
        if (!hasPermission(context)) return
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        if (!manager.areNotificationsEnabled()) return
        try {
            // Keep the channel used by the old optional notification transport.
            // Existing channel importance or user settings are retained by Android.
            if (manager.getNotificationChannel(CHANNEL_ID) == null) {
                manager.createNotificationChannel(
                    NotificationChannel(CHANNEL_ID, context.getString(R.string.app_name), NotificationManager.IMPORTANCE_DEFAULT),
                )
            }
            val open = PendingIntent.getActivity(
                context, OPTIONAL_ALERT_ACTION, PolarisUiIntents.launcher(context),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            val notification = Notification.Builder(context, CHANNEL_ID)
                .setContentTitle(alert.title)
                .setContentText(alert.body)
                .setStyle(Notification.BigTextStyle().bigText(alert.body))
                .setSmallIcon(R.drawable.quick_power)
                .setVisibility(Notification.VISIBILITY_PRIVATE)
                .setAutoCancel(true)
                .setContentIntent(open)
                .build()
            manager.notify("polaris-optional", alert.id, notification)
        } catch (error: RuntimeException) {
            Log.d(TAG, "Could not post optional notification: ${error.javaClass.simpleName}")
        }
    }

}
