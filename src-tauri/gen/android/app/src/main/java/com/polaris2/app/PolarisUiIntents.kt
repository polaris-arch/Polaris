package com.polaris2.app

import android.content.Context
import android.content.Intent
import android.net.Uri

/**
 * Explicit target for system entries that bring the existing app UI forward.
 * This creates intents only. It neither grants permission nor admits a connection.
 */
internal object PolarisUiIntents {
    private val entryActivity = MainActivity::class.java

    fun launcher(context: Context): Intent = Intent(Intent.ACTION_MAIN)
        .addCategory(Intent.CATEGORY_LAUNCHER)
        .setClass(context, entryActivity)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

    fun foreground(context: Context): Intent = Intent(context, entryActivity)
        .setFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)

    fun notificationView(context: Context, uri: Uri): Intent = Intent(context, entryActivity)
        .setAction(Intent.ACTION_VIEW)
        .setData(uri)
        .setFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)

    /** An already foregrounded launcher task has no payload to deliver to the renderer. */
    fun isPlainLauncherReentry(intent: Intent): Boolean {
        val category = intent.categories?.singleOrNull()
        return intent.action == Intent.ACTION_MAIN &&
            (category == Intent.CATEGORY_LAUNCHER || category == Intent.CATEGORY_LEANBACK_LAUNCHER) &&
            intent.data == null && intent.type == null && intent.clipData == null &&
            intent.selector == null && intent.extras?.isEmpty != false
    }
}
