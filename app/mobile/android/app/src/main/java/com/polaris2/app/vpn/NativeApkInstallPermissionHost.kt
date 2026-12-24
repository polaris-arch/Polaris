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
import android.util.Log
import androidx.core.content.FileProvider
import java.io.File

/** Source for the current Activity's existing APK result owner, not a factory. */
internal interface ApkInstallPermissionActivity {
    fun apkInstallPermissionHost(): NativeApkInstallPermissionHost?
}

/**
 * Adapts the platform Activity callbacks to the APK install permission owner.
 *
 * The product host must pass its authoritative active-window check and forward its
 * Activity lifecycle, saved watermark, and onActivityResult. No pending reply is
 * restored after Activity recreation. The permission receipt never launches an APK.
 * PolarisNativeActivity owns the framework result and delivers its native receipt.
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

    internal sealed interface InstallReceipt {
        data class Handoff(val handedOff: Boolean, val reason: String?) : InstallReceipt
        data class Rejected(val message: String) : InstallReceipt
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

    /** Only the admitted foreground install click can hand an APK to Android. */
    internal fun install(
        origin: Activity,
        apkPath: String,
        expiresAtEpochMs: Long,
        anotherPermissionPending: () -> Boolean,
        reply: (InstallReceipt) -> Unit,
    ) {
        if (System.currentTimeMillis() >= expiresAtEpochMs ||
            origin !== activity || anotherPermissionPending() || !isActive() || !owner.beginInstall()
        ) {
            reply(InstallReceipt.Rejected(INSTALL_UNAVAILABLE))
            return
        }
        try {
            val outcome = handOffToSystemInstaller(apkPath, expiresAtEpochMs)
            owner.finishInstall(outcome.handedOff)
            reply(outcome)
        } catch (e: Throwable) {
            owner.finishInstall(false)
            Log.e(TAG, "交系统安装器失败", e)
            reply(InstallReceipt.Rejected(e.message ?: e.toString()))
        }
    }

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

    /** Deliver only after the existing foreground owner admits this install. */
    private fun handOffToSystemInstaller(apkPath: String, expiresAtEpochMs: Long): InstallReceipt.Handoff {
        val apk = File(apkPath).canonicalFile
        val cacheRoot = activity.cacheDir.canonicalFile
        // 在请求 FileProvider 前校验 IPC 传入的路径，保留非私有包的明确原因码。
        // 两端先经 canonicalFile 归一化，目录比较涵盖符号链接和 `..`。
        // 判据：`app/tests/android_native_surface_wiring.rs` 的
        // `installer_refuses_packages_outside_the_private_cache`（含极性对照）。
        if (!apk.path.startsWith(cacheRoot.path + File.separator)) {
            Log.e(TAG, "拒绝交付：APK 不在应用私有目录里（${apk.path}）")
            return InstallReceipt.Handoff(false, REASON_NOT_APP_PRIVATE)
        }
        if (!apk.isFile) {
            Log.e(TAG, "拒绝交付：APK 不存在（${apk.path}）")
            return InstallReceipt.Handoff(false, REASON_PACKAGE_MISSING)
        }

        // 🔴 授权判据必须在 startActivity **之前**：没授权时 startActivity 不抛异常，
        // 系统只是不装 —— 那就是「点了更新什么都没发生」，本批明令禁止的形态。
        if (!activity.packageManager.canRequestPackageInstalls()) {
            return InstallReceipt.Handoff(false, APK_PERMISSION_REASON_DENIED)
        }

        val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", apk)
        val intent = Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, APK_MIME)
            // content:// 的一次性读授权。少了它，安装器拿到 uri 也读不动。
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            // 保持系统安装器独立的任务栈；授权等待在另一条命令里结算。
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return try {
            check(System.currentTimeMillis() < expiresAtEpochMs) {
                "安装请求已过期，请再次点击安装"
            }
            activity.startActivity(intent)
            InstallReceipt.Handoff(true, null)
        } catch (e: ActivityNotFoundException) {
            Log.e(TAG, "本机没有能处理 APK 安装 intent 的组件", e)
            InstallReceipt.Handoff(false, REASON_NO_INSTALLER)
        }
    }

    internal companion object {
        internal const val INSTALL_UNAVAILABLE = "请回到应用完成当前安装操作后重试"
        private const val TAG = "PolarisVpnPlugin"
        private const val WATERMARK = "polaris.native.apkSettings.nextCode"

        /** APK 的 MIME —— 系统安装器就是靠它认领 `ACTION_VIEW` 的。 */
        private const val APK_MIME = "application/vnd.android.package-archive"

        /** 给的路径不在应用私有 cache 目录里 —— 接线错误，不是用户能修的。 */
        private const val REASON_NOT_APP_PRIVATE = "package-not-app-private"

        /** 路径上没有这个文件（多半是还没下载 / 下载被清理了）。 */
        private const val REASON_PACKAGE_MISSING = "package-missing"

        /** 本机没有能处理 APK 安装 intent 的组件。 */
        private const val REASON_NO_INSTALLER = "no-installer-activity"
    }
}
