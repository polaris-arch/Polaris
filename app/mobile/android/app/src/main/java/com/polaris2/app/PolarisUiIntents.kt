package com.polaris2.app

import android.content.Context
import android.content.Intent
import android.net.Uri
import com.polaris2.app.vpn.MainKernelExactTarget
import java.util.UUID

internal data class TaildropNotification(val endpointTag: String, val owner: MainKernelExactTarget) {
    val receipt: String = UUID.randomUUID().toString()
}

/**
 * Explicit target for system entries that bring the existing app UI forward.
 * This creates intents only. It neither grants permission nor admits a connection.
 */
internal object PolarisUiIntents {
    private val entryActivity = PolarisNativeActivity::class.java
    private const val NOTIFICATION_RUN = "com.polaris2.app.notification.RUN"
    private const val NOTIFICATION_BIRTH = "com.polaris2.app.notification.BIRTH"
    private const val TAILDROP_ACTION = "taildrop?endpoint="

    fun launcher(context: Context): Intent = Intent(Intent.ACTION_MAIN)
        .addCategory(Intent.CATEGORY_LAUNCHER)
        .setClass(context, entryActivity)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

    fun foreground(context: Context): Intent = Intent(context, entryActivity)
        .setFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)

    fun notificationView(context: Context, uri: Uri, owner: MainKernelExactTarget): Intent =
        Intent(context, entryActivity)
            .setAction(Intent.ACTION_VIEW)
            .setData(uri)
            .putExtra(NOTIFICATION_RUN, owner.runId)
            .putExtra(NOTIFICATION_BIRTH, owner.birthNonce)
            .setFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)

    fun taildropNotification(intent: Intent): TaildropNotification? {
        // The immutable notification targets the private Activity directly.
        val uri = intent.data ?: return null
        if (intent.action != Intent.ACTION_VIEW || intent.component?.className != entryActivity.name ||
            uri.scheme != "sing-box" || !uri.isOpaque || uri.fragment != null) return null
        val encoded = uri.encodedSchemeSpecificPart ?: return null
        if (!encoded.startsWith(TAILDROP_ACTION)) return null
        val tag = encoded.removePrefix(TAILDROP_ACTION)
        if (tag.isEmpty() || tag.contains('&') || tag.contains('=')) return null
        val run = intent.getStringExtra(NOTIFICATION_RUN) ?: return null
        val birth = intent.getStringExtra(NOTIFICATION_BIRTH) ?: return null
        val owner = MainKernelExactTarget(run, birth)
        return TaildropNotification(Uri.decode(tag), owner).takeIf { owner.isValid() }
    }
}
