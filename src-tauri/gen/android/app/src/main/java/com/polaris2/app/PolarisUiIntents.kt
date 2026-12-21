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
}
