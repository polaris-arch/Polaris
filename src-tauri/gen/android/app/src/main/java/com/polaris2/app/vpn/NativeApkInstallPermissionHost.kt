package com.polaris2.app.vpn

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings

/** Source for the current Activity's existing APK result owner, not a factory. */
internal interface ApkInstallPermissionActivity {
    fun apkInstallPermissionHost(): NativeApkInstallPermissionHost?
}

/**
 * Framework Activity adapter for Polaris launchers; no AndroidX or Tauri types.
 *
 * The product host must pass its authoritative active-window check and forward its
 * Activity lifecycle, saved watermark, and onActivityResult. No pending reply is
 * restored after Activity recreation. The permission receipt never launches an APK.
 * MainActivity consumes it today; no Tauri transport callback owns this result.
 */
class NativeApkInstallPermissionHost internal constructor(
    private val activity: Activity,
    savedInstanceState: Bundle?,
    private val isCurrentHost: () -> Boolean,
) {
    sealed interface Receipt {
        data class Read(val granted: Boolean, val reason: String?) : Receipt
        data class Rejected(val message: String) : Receipt
    }

    private class Request(val reply: (Receipt) -> Unit)
    private val handler = Handler(Looper.getMainLooper())
    private val codes = NativeApkSettingsCodes.process.also { codes ->
        savedInstanceState?.getInt(WATERMARK)?.let(codes::restoreWatermark)
    }
    private val results = NativeApkSettingsResults<Request>(codes)
    private var resumed = false
    private var destroyed = false

    private val owner = ApkInstallPermissionOwner(
        isResumed = ::isActive,
        currentTimeMillis = System::currentTimeMillis,
        elapsedRealtime = SystemClock::elapsedRealtime,
        hasPermission = { activity.packageManager.canRequestPackageInstalls() },
        openSettings = ::openUnknownSourcesSettings,
        post = { handler.post(it) },
        postDelayed = { task, delay -> handler.postDelayed(task, delay) },
        remove = { handler.removeCallbacks(it) },
        resolve = { request, granted, reason -> settle(request, Receipt.Read(granted, reason)) },
        reject = { request, message -> settle(request, Receipt.Rejected(message)) },
    )

    fun request(expiresAtEpochMs: Long, anotherPermissionPending: Boolean, reply: (Receipt) -> Unit) =
        owner.request(Request(reply), expiresAtEpochMs, anotherPermissionPending)

    fun busy(): Boolean = owner.busy()
    fun beginInstall(): Boolean = isActive() && owner.beginInstall()
    fun finishInstall(handedOff: Boolean) = owner.finishInstall(handedOff)

    fun onResume() {
        if (destroyed) return
        resumed = true
        owner.onResume()
    }

    fun onPause() {
        resumed = false
        results.onPause()
        owner.onPause()
    }

    fun onSaveInstanceState(out: Bundle) {
        out.putInt(WATERMARK, codes.watermark())
    }

    /** The result code and Intent supplied by Settings are not permission evidence. */
    fun onActivityResult(requestCode: Int): Boolean =
        results.onActivityResult(requestCode, owner::onActivityResult)

    fun onDestroy() {
        if (destroyed) return
        destroyed = true
        resumed = false
        results.destroy()
        owner.onDestroy()
    }

    private fun isActive(): Boolean =
        resumed && !destroyed && !activity.isFinishing && !activity.isDestroyed && isCurrentHost()

    private fun settle(request: Request, receipt: Receipt) {
        results.discard(request)
        request.reply(receipt)
    }

    @Suppress("DEPRECATION") // NativeActivity has the framework Activity result callback.
    private fun openUnknownSourcesSettings(request: Request): Boolean {
        val intent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES)
            .setData(Uri.parse("package:${activity.packageName}"))
        return try {
            results.launch(request) { code -> activity.startActivityForResult(intent, code) }
            true
        } catch (_: ActivityNotFoundException) {
            false
        }
    }

    private companion object {
        const val WATERMARK = "polaris.native.apkSettings.nextCode"
    }
}
