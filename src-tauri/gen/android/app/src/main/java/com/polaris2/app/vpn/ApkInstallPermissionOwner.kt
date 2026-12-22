package com.polaris2.app.vpn

internal const val APK_PERMISSION_REASON_DENIED = "unknown-sources-denied"
internal const val APK_PERMISSION_REASON_NO_SETTINGS = "unknown-sources-settings-unavailable"

/**
 * One foreground owner for an APK permission request and the install handoff exclusion gate.
 *
 * The Activity supplies the clocks, main-thread scheduler, settings result and current
 * PackageManager read. This owner does not interpret Settings result codes and has no APK,
 * installer launch or Tauri dependency. Call from the foreground host's main thread only.
 */
internal class ApkInstallPermissionOwner<R : Any>(
    private val isResumed: () -> Boolean,
    private val currentTimeMillis: () -> Long,
    private val elapsedRealtime: () -> Long,
    private val hasPermission: () -> Boolean,
    private val openSettings: (R) -> Boolean,
    private val post: (Runnable) -> Unit,
    private val postDelayed: (Runnable, Long) -> Unit,
    private val remove: (Runnable) -> Unit,
    private val resolve: (R, Boolean, String?) -> Unit,
    private val reject: (R, String) -> Unit,
) {
    private var flow = ApkInstallPermissionFlow<R>()
    private var timeout: Runnable? = null

    fun busy() = flow.busy()
    fun beginInstall() = flow.beginInstall()
    fun finishInstall(handedOff: Boolean) = flow.finishInstall(handedOff)

    fun request(request: R, expiresAtEpochMs: Long, anotherPermissionPending: Boolean) {
        val remaining = (expiresAtEpochMs - currentTimeMillis()).coerceAtMost(90_000L)
        if (remaining <= 0 || !isResumed()) {
            reject(request, "安装授权请求已过期或应用不在前台，请重试")
            return
        }
        if (anotherPermissionPending ||
            !flow.beginPermission(request, elapsedRealtime() + remaining)
        ) {
            reject(request, "系统授权或安装窗口已打开，请先完成当前操作")
            return
        }
        try {
            if (hasPermission()) {
                complete(request)
                return
            }
            val task = Runnable {
                flow.expire(request, elapsedRealtime())?.let {
                    clearTimeout()
                    reject(it, "等待安装授权超时，请完成授权后再次点击安装")
                }
            }
            timeout = task
            postDelayed(task, remaining)
            if (!openSettings(request)) {
                flow.takeReturned(request)
                clearTimeout()
                resolve(request, false, APK_PERMISSION_REASON_NO_SETTINGS)
            }
        } catch (e: Exception) {
            flow.takeReturned(request)
            clearTimeout()
            reject(request, "无法打开或确认安装授权：${e.message}")
        }
    }

    fun onActivityResult(request: R) {
        if (isResumed()) complete(request)
    }

    fun onPause() = flow.paused()

    fun onResume() {
        flow.resumed()
        // The lifecycle owner may reach RESUMED after its onResume dispatch finishes.
        post(Runnable { if (isResumed()) complete() })
    }

    fun onDestroy() {
        flow.destroy()?.let { reject(it, "安装授权已中断，请再次点击安装重试") }
        flow = ApkInstallPermissionFlow()
        clearTimeout()
    }

    private fun complete(request: R? = null) {
        val pending = flow.takeReturned(request) ?: return
        clearTimeout()
        if (elapsedRealtime() >= pending.deadline) {
            reject(pending.invoke, "等待安装授权超时，请再次点击安装")
            return
        }
        try {
            val granted = hasPermission()
            if (elapsedRealtime() >= pending.deadline) {
                reject(pending.invoke, "等待安装授权超时，请再次点击安装")
                return
            }
            resolve(pending.invoke, granted, if (granted) null else APK_PERMISSION_REASON_DENIED)
        } catch (e: Exception) {
            reject(pending.invoke, "无法确认安装授权：${e.message}")
        }
    }

    private fun clearTimeout() {
        timeout?.let(remove)
        timeout = null
    }
}
