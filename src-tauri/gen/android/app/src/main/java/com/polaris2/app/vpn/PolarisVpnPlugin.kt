// 本仓自有文件（非移植）。
package com.polaris2.app.vpn

import android.Manifest
import android.app.Activity
import android.app.KeyguardManager
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.content.pm.ResolveInfo
import android.hardware.biometrics.BiometricManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.net.VpnService
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import androidx.activity.result.ActivityResult
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import app.tauri.plugin.PluginManager
import com.polaris2.app.MainActivity
import com.polaris2.app.PolarisBackupAgent
import com.polaris2.app.BuildConfig
import io.nekohasekai.libbox.Libbox
import java.io.File
import java.util.Locale
import java.util.UUID
import java.util.concurrent.TimeUnit
import org.json.JSONArray
import org.json.JSONObject

@InvokeArg
class ScreenOrientationArgs {
    var followScreenOrientation: Boolean? = null
}

@InvokeArg
class DeviceConditionsArgs {
    var queryId: String? = null
}

@InvokeArg
class TailscaleStoreArgs {
    lateinit var operation: String
    var binding: String? = null
    var instanceId: String? = null
    var expectedActualConfigDigest: String? = null
    var runId: String? = null
    var birthNonce: String? = null
    var stateFile: String? = null
    var actionRequestId: String? = null
}

@InvokeArg
class RefreshQuickControlsArgs {
    var settledRouting: String? = null
}

@InvokeArg
class DebugDiagnosticsArgs {
    var languageTag: String? = null
}

@InvokeArg
class DebugReportArgs {
    lateinit var report: String
}

@InvokeArg
class MainStartArgs {
    lateinit var configContent: String
    lateinit var runId: String
    lateinit var configDigest: String
    var claim: String? = null
    lateinit var lifecycleEvents: Channel
}

@InvokeArg
class LegacyFenceArgs {
    lateinit var fenceId: String
}

@InvokeArg
class MainExactTargetArgs {
    lateinit var runId: String
    lateinit var birthNonce: String

    internal fun target() = MainKernelExactTarget(runId, birthNonce)
}

@InvokeArg
class TailnetRouteArgs {
    lateinit var runId: String
    lateinit var birthNonce: String
    lateinit var nonce: String
    lateinit var incarnation: String
    lateinit var appliedRevision: String
    lateinit var effectiveDigest: String
    lateinit var controlRevision: String
    lateinit var deadlineElapsedMillis: String
    var positiveRoutes: Boolean = false
    lateinit var expected: List<String>
    lateinit var target: List<String>
}

@InvokeArg
class MainStartReservationArgs {
    lateinit var runId: String
}

@InvokeArg
class SystemStartStatusArgs {
    lateinit var lifecycleEvents: Channel
}

internal sealed interface MainStartSlot {
    val runId: String
    val nativeTicket: AndroidNativeAdmission.Ticket
}

internal data class MainStartReservation(
    override val runId: String,
    override val nativeTicket: AndroidNativeAdmission.Ticket,
    val revoked: Boolean = false,
) : MainStartSlot

internal data class MainStartRequest(
    val configContent: String,
    override val runId: String,
    val configDigest: String,
    val claim: String?,
    override val nativeTicket: AndroidNativeAdmission.Ticket,
    val lifecycleEvents: Channel? = null,
) : MainStartSlot

@InvokeArg
class CheckArgs {
    lateinit var configContent: String
}

@InvokeArg
class TransientLoginStartArgs {
    lateinit var instanceId: String
    lateinit var configContent: String
}

@InvokeArg
class TransientLoginInstanceArgs {
    lateinit var instanceId: String
}

@InvokeArg
class TransientSpeedtestStartArgs {
    lateinit var instanceId: String
    lateinit var configContent: String
}

@InvokeArg
class TransientSpeedtestInstanceArgs {
    lateinit var instanceId: String
}

@InvokeArg
class BootAutoConnectArgs {
    var enabled: Boolean = false
}

@InvokeArg
class SystemBackupArgs {
    var enabled: Boolean = false
}

@InvokeArg
class InstallApkArgs {
    /**
     * 已下载好的 APK **绝对路径**（Rust 侧 `update_download` 落到 `app_cache_dir()/updates/` 的那一份）。
     *
     * Kotlin 侧不下载、不校验摘要、不改名 —— 完整性由 Rust 那条腿的 sha256 / fileSize 三级判据负责
     * （`commands/updater/app_update.rs`）。这里只做一件事：确认这个路径落在应用私有 cache 目录里，
     * 然后把它交给系统安装器。多写一份下载/校验就是第二份真值。
     */
    lateinit var apkPath: String
    var expiresAtEpochMs: Long = 0
}

@InvokeArg
class ApkInstallPermissionArgs {
    var expiresAtEpochMs: Long = 0
}

@InvokeArg
class PollArgs {
    /**
     * 上一批**已被 Rust 收下**的最后一帧序号；`0` = 新流的第一次取帧。
     *
     * 这是数据面交接的账本：Kotlin 侧只在收到更大的 `after` 时才裁掉旧帧，故一次请求白跑
     * （回执迟到、future 被丢）不会丢帧。理由见 `StatsBridge.kt` 的类文档。
     */
    var after: Long = 0
}

/** Android 17 起，targetSdk 37 的应用访问局域网要 ACCESS_LOCAL_NETWORK；更早的系统无此权限。 */
internal fun needsLocalNetworkPermission(sdkInt: Int, granted: Boolean): Boolean =
    sdkInt >= Build.VERSION_CODES.CINNAMON_BUN && !granted

/**
 * Rust ↔ Kotlin/libbox 起停核桥的 Kotlin 半边。
 *
 * 设计与判据：`~/docs/polaris/design/polaris-android-rust-kotlin-bridge-design-2026-09-04.md`。
 *
 * # 承重：`@Command` 里绝不阻塞
 *
 * `PluginManager.runCommand` 在**主线程**被调用 ⇒ 本类的每个 `@Command` 方法体都跑在 Android
 * 主线程上。起核是秒级（`startOrReloadService` 同步走完内核启动），在主线程等它 = ANR，且
 * `startForeground` 的 5 秒窗口也会被吃掉。故三个命令一律「立刻返回 + 把 `Invoke` 存起来」，
 * 由 [`VpnBridge`] 在 `BoxService` 的工作线程里结账。`Invoke` 是纯值对象（持两个 callback id +
 * 一个 `sendResponse` lambda），跨线程 resolve/reject 是它被设计出来的用法。
 *
 * # 错误码原样过桥
 *
 * `invoke.reject(msg, code)` 的 `code` 会被 Tauri 放进 `ErrorResponse.code`，Rust 侧据此落
 * `StartError::coded`。码的取值集由 Rust 侧白名单收口（见 `runtime/proxy/android_bridge.rs`
 * 的 `map_rejected_code`）—— 这里写的串不构成新码，只是在已有码里选一个。
 */
@TauriPlugin
class PolarisVpnPlugin(private val firstActivity: Activity) : Plugin(firstActivity) {
    /** The plugin outlives its first activity: a connected app keeps its process when the user swipes the card away. */
    private val activity: Activity get() = PluginManager.activity ?: firstActivity

    @Command
    fun wifiChoices(invoke: Invoke) {
        Thread({
            try {
                val connected = AssociatedWifi.connectedChoices()
                invoke.resolve(JSObject().put("connected", JSONArray(connected.names)).put("saved", JSONArray())
                    .put("connectedIssue", connected.issue))
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                invoke.reject("Wi-Fi list read interrupted")
            }
        }, "polaris-wifi-choices").start()
    }

    /** Privacy lock: only a device without a screen lock makes system authentication unavailable. */
    @Command
    fun deviceSecure(invoke: Invoke) {
        val keyguard = activity.getSystemService(KeyguardManager::class.java)
        invoke.resolve(JSObject().put("secure", keyguard?.isDeviceSecure != false))
    }

    /** Privacy lock: open the screen-lock settings, or the Settings home where that page is missing. */
    @Command
    fun openSecuritySettings(invoke: Invoke) {
        // API 30+ enrollment sets up a PIN, pattern or password first when none exists.
        // Without biometric hardware it has nothing to enroll, so start at the security page.
        val enroll = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
            activity.getSystemService(BiometricManager::class.java)
                ?.canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_WEAK)
                .let { it != BiometricManager.BIOMETRIC_ERROR_NO_HARDWARE && it != BiometricManager.BIOMETRIC_ERROR_HW_UNAVAILABLE }
        val intents = listOfNotNull(
            if (enroll) Settings.ACTION_BIOMETRIC_ENROLL else null,
            Settings.ACTION_SECURITY_SETTINGS,
            Settings.ACTION_SETTINGS,
        )
        try {
            for (action in intents) {
                try {
                    activity.startActivity(Intent(action))
                    invoke.resolve()
                    return
                } catch (_: ActivityNotFoundException) {
                }
            }
            invoke.reject("Android settings are unavailable")
        } catch (_: SecurityException) {
            invoke.reject("Android denied access to settings")
        }
    }

    @Command
    fun wifiScenePermission(invoke: Invoke) {
        invoke.resolve(JSObject().put("granted", hasPreciseWifiPermission(activity)))
    }

    @Command
    fun requestWifiScenePermission(invoke: Invoke) {
        val host = activity as? MainActivity
        if (hasPreciseWifiPermission(activity)) {
            AssociatedWifi.hostPermissionChanged()
            wifiScenePermission(invoke)
        } else if (host == null || !installActivityResumed()) {
            invoke.resolve(JSObject().put("granted", false))
        } else {
            host.requestWifiScenePermission { granted ->
                invoke.resolve(JSObject().put("granted", granted))
            }
        }
    }

    @Command
    fun openWifiSceneSettings(invoke: Invoke) {
        val intent = if (wifiLocationEnabled(activity) == false) {
            Intent(Settings.ACTION_LOCATION_SOURCE_SETTINGS)
        } else {
            Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                .setData(Uri.fromParts("package", activity.packageName, null))
        }
        try {
            activity.startActivity(intent)
            invoke.resolve()
        } catch (_: ActivityNotFoundException) {
            invoke.reject("Android location settings are unavailable")
        } catch (_: SecurityException) {
            invoke.reject("Android denied access to location settings")
        }
    }

    /** Scoped TS facts only; ordinary ACK/global ledger state remain unchanged. */
    @Command
    fun tailscaleStoreCustody(invoke: Invoke) {
        val args = invoke.parseArgs(TailscaleStoreArgs::class.java)
        Thread({
            val ledger = AndroidNativeAdmissionGate.ledger
            try {
                fun originalNativeBinding(): JSONObject { return JSONObject(checkNotNull(args.binding)) }
                fun respond(value: JSONObject) { invoke.resolve(JSObject().put("envelope", value.toString())) }
                val value = when (args.operation) {
                    "observeLogin" -> checkNotNull(ledger.observeTailscaleOwner(AndroidNativeAdmission.Kind.Login,
                        checkNotNull(args.instanceId))).also { original ->
                        check(original.getString("actualConfigDigest") == args.expectedActualConfigDigest)
                    }
                    "observeMain" -> {
                        val attempt = checkNotNull(MainKernelAttemptRegistry.ownerForDrain()).attempt
                        synchronized(attempt.operationLock) {
                            check(MainKernelAttemptRegistry.isCurrent(attempt))
                            check((args.runId == null && args.birthNonce == null) ||
                                (args.runId == attempt.runId && args.birthNonce == attempt.birthNonce))
                            checkNotNull(attempt.tailscaleStore).wire()
                        }
                    }
                    "observeRuntimeMain" -> {
                        val attempt = checkNotNull(MainKernelAttemptRegistry.ownerForDrain()).attempt
                        check(args.runId == attempt.runId && args.birthNonce == attempt.birthNonce)
                        AndroidRuntimeTailscaleBridge.observe(attempt, checkNotNull(args.expectedActualConfigDigest))
                    }
                    "checkRuntimeMainAdmission" -> {
                        val attempt = checkNotNull(MainKernelAttemptRegistry.ownerForDrain()).attempt
                        check(args.runId == attempt.runId && args.birthNonce == attempt.birthNonce)
                        AndroidRuntimeTailscaleBridge.checkAdmission(attempt, ledger)
                    }
                    "readRuntimeMainHistory" -> AndroidRuntimeTailscaleBridge.readHistory(originalNativeBinding(), ledger)
                    "acknowledgeRuntimeMainHistory" -> AndroidRuntimeTailscaleBridge.readHistory(originalNativeBinding(), ledger, acknowledge = true)
                    "acknowledgeAbortedRuntimeMain" -> AndroidRuntimeTailscaleBridge.acknowledgeAborted(originalNativeBinding(), ledger)
                    "readMain", "readLogin" -> checkNotNull(ledger.readTailscaleOwner(originalNativeBinding())).also {
                        check(it.getString("producerKind") == if (args.operation == "readMain") "Main" else "Login")
                    }
                    "closeLogin" -> {
                        val original = originalNativeBinding()
                        check(original.getString("producerKind") == "Login")
                        val request = checkNotNull(args.actionRequestId)
                        ledger.beginTailscaleClose(original, request)
                        TransientLoginHost.closeTailscale(original) { failure ->
                            respond(tailscaleStoreClosed(request, failure == null, ledger.readTailscaleOwner(original)))
                        }
                        return@Thread
                    }
                    "beginWarm" -> ledger.beginWarm(originalNativeBinding())
                    "readWarm" -> ledger.readWarm(originalNativeBinding())
                    "finishWarm" -> ledger.finishWarm(originalNativeBinding())
                    "closeWarm" -> {
                        val tuple = originalNativeBinding()
                        ledger.beginWarmClose(tuple, checkNotNull(args.actionRequestId))
                        TransientLoginHost.closeTailscale(tuple) { _ ->
                            runCatching { respond(ledger.readWarm(tuple)) }.onFailure { invoke.reject("nativeRetirementUnknown", "TAILSCALE_LOGIN_FAILED") }
                        }
                        return@Thread
                    }
                    "query", "begin", "finish" -> ledger.tailscaleTargetAction(originalNativeBinding(), checkNotNull(args.stateFile),
                        checkNotNull(args.actionRequestId), args.operation)
                    else -> error("nativeRetirementUnknown")
                }
                respond(value)
            } catch (_: Throwable) {
                // No original config, URL, key or native error text crosses this scoped channel.
                invoke.reject("nativeRetirementUnknown", "TAILSCALE_LOGIN_FAILED")
            }
        }, "polaris-ts-store-custody").start()
    }

    private fun tailscaleStoreClosed(request: String, closed: Boolean, store: JSONObject?): JSONObject {
        return JSONObject().put("originalCloseRequestId", request).put("ordinaryCloseState", if (closed) "Closed" else "Unknown")
            .also { reply -> store?.let { reply.put("store", it) } }
    }

    @Command
    fun listBindableInterfaces(invoke: Invoke) {
        Thread {
            runCatching { InterfaceBoundSocket.interfaces() }
                .onSuccess { rows ->
                    invoke.resolve(JSObject().put("interfaces", JSONArray(rows.map(::bindableInterface))))
                }
                .onFailure { invoke.reject("Android network interface enumeration failed", "NETWORK_INTERFACE_LIST_FAILED") }
        }.start()
    }

    /**
     * 周期测速每轮准入前查一次：活动网络是否计费、系统是否处于省电模式。只读，不改任何状态。
     * VPN 自身声明为非计费并跟随底层网络，所以 `isActiveNetworkMetered` 反映的是底层网络。
     */
    @Command
    fun deviceConditions(invoke: Invoke) {
        val queryId = invoke.parseArgs(DeviceConditionsArgs::class.java).queryId
        Thread {
            runCatching {
                val connectivity = activity.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
                val power = activity.getSystemService(Context.POWER_SERVICE) as PowerManager
                val observation = DefaultNetworkMonitor.networkObservation()
                JSObject()
                    .put("metered", connectivity.isActiveNetworkMetered)
                    .put("powerSave", power.isPowerSaveMode)
                    .put("queryId", queryId)
                    .put("networkObservation", networkObservation(observation))
                    .apply {
                        if (observation.settledLoss && physicalNetworkAbsent(connectivity) &&
                            DefaultNetworkMonitor.networkObservation() == observation) {
                            put("networkOffline", true)
                        }
                    }
            }
                .onSuccess { invoke.resolve(it) }
                .onFailure { invoke.reject("Android device conditions query failed", "DEVICE_CONDITIONS_FAILED") }
        }.start()
    }

    @Suppress("DEPRECATION") // Confirm an observed loss once, outside the SDK callback.
    private fun physicalNetworkAbsent(connectivity: ConnectivityManager): Boolean =
        runCatching {
            connectivity.allNetworks.all { network ->
                val caps = connectivity.getNetworkCapabilities(network) ?: return@all false
                caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) ||
                    !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN) ||
                    !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) ||
                    !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED)
            }
        }.getOrDefault(false)

    private fun networkObservation(observation: DefaultNetworkObservationSnapshot): JSObject = JSObject()
        .put("version", 1)
        .put("sourceEpoch", observation.sourceEpoch)
        .put("seq", observation.seq)
        .put("currentKnown", observation.currentKnown)
        .put("coverageGap", observation.coverageGap)

    private fun bindableInterface(row: BindableInterface): JSObject = JSObject()
        .put("name", row.name)
        .put("displayName", row.displayName)
        .put("isUp", row.isUp)
        .put("addresses", JSONArray(row.addresses))

    @Command
    fun startTransientLogin(invoke: Invoke) {
        val args = invoke.parseArgs(TransientLoginStartArgs::class.java)
        TransientLoginHost.start(args.instanceId, args.configContent) { failure ->
            if (failure == null) invoke.resolve()
            else invoke.reject(
                failure.message,
                failure.code ?: if (failure is TransientLoginHost.SystemInterfaceFailure) SystemEndpointGuard.ERROR else "TAILSCALE_LOGIN_FAILED",
            )
        }
    }

    @Command
    fun closeTransientLogin(invoke: Invoke) {
        val args = invoke.parseArgs(TransientLoginInstanceArgs::class.java)
        TransientLoginHost.closeCoded(args.instanceId) { failure ->
            if (failure == null) invoke.resolve() else invoke.reject(failure.message, failure.code ?: "TAILSCALE_LOGIN_CANCEL_FAILED")
        }
    }

    @Command
    fun transientLoginStatus(invoke: Invoke) {
        val args = invoke.parseArgs(TransientLoginInstanceArgs::class.java)
        invoke.resolve(JSObject().put("running", TransientLoginHost.running(args.instanceId)))
    }

    @Command
    fun startTransientSpeedtest(invoke: Invoke) {
        val args = invoke.parseArgs(TransientSpeedtestStartArgs::class.java)
        TransientSpeedtestHost.startCoded(args.instanceId, args.configContent) { failure ->
            if (failure == null) invoke.resolve()
            else invoke.reject(failure.message, failure.code ?: "TRANSIENT_SPEEDTEST_FAILED")
        }
    }

    @Command
    fun closeTransientSpeedtest(invoke: Invoke) {
        val args = invoke.parseArgs(TransientSpeedtestInstanceArgs::class.java)
        TransientSpeedtestHost.closeCoded(args.instanceId) { failure ->
            if (failure == null) invoke.resolve()
            else invoke.reject(failure.message, failure.code ?: "TRANSIENT_SPEEDTEST_CLEANUP_UNKNOWN")
        }
    }

    @Command
    fun transientSpeedtestStatus(invoke: Invoke) {
        val args = invoke.parseArgs(TransientSpeedtestInstanceArgs::class.java)
        invoke.resolve(JSObject().put("state", TransientSpeedtestHost.status(args.instanceId)))
    }

    @Command
    fun collectDebugDiagnostics(invoke: Invoke) {
        if (!BuildConfig.DEBUG) { invoke.reject("Debug reports are disabled"); return }
        val args = invoke.parseArgs(DebugDiagnosticsArgs::class.java)
        Thread {
            runCatching { DebugDiagnostics.collect(activity.applicationContext, args.languageTag) }
                .onSuccess { invoke.resolve(JSObject().put("text", it)) }
                .onFailure { invoke.reject("Could not collect Android diagnostics") }
        }.start()
    }

    @Command
    fun shareDebugReport(invoke: Invoke) {
        if (!BuildConfig.DEBUG) { invoke.reject("Debug reports are disabled"); return }
        val args = invoke.parseArgs(DebugReportArgs::class.java)
        if (args.report.toByteArray(Charsets.UTF_8).size > 4 * 1024 * 1024) {
            invoke.reject("Report is too large")
            return
        }
        Thread {
            runCatching {
                val dir = File(activity.cacheDir, "debug-reports")
                check(dir.isDirectory || dir.mkdirs())
                // Immutable per export: a receiving app may read the URI after another export.
                val file = File(dir, "polaris-debug-${System.currentTimeMillis()}-${UUID.randomUUID()}.md")
                file.writeText(args.report)
                dir.listFiles()?.filter { it.name.startsWith("polaris-debug-") && it.extension == "md" }
                    ?.sortedByDescending { it.lastModified() }?.drop(5)?.forEach { it.delete() }
                FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", file)
            }.onSuccess { uri ->
                activity.runOnUiThread {
                    runCatching {
                        check(!activity.isFinishing && !activity.isDestroyed)
                        val intent = Intent(Intent.ACTION_SEND).apply {
                            type = "text/plain"
                            putExtra(Intent.EXTRA_STREAM, uri)
                            clipData = ClipData.newRawUri("Polaris diagnostic report", uri)
                            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                        }
                        activity.startActivity(Intent.createChooser(intent, null))
                    }.onSuccess { invoke.resolve() }
                        .onFailure { invoke.reject("Could not open Android share sheet") }
                }
            }.onFailure { invoke.reject("Could not prepare diagnostic report") }
        }.start()
    }

    // 只在主线程读写。取消后仍保留窗口占位，直到旧回调归来，避免覆盖 Tauri 的单个结果回调。
    private var pendingVpnPermission: Invoke? = null
    private var vpnPermissionCancelled = false

    /** 授权独立于起核：用户阅读系统弹窗的时间不占用 Rust 的 30 秒起核预算。 */
    @Command
    fun requestVpnPermission(invoke: Invoke) {
        if (pendingVpnPermission != null || apkInstallFlow.busy()) {
            invoke.reject("系统授权或安装窗口已打开，请先完成当前操作", ERR_VPN_PERMISSION_DENIED)
            return
        }
        try {
            val intent = VpnService.prepare(activity)
            if (intent == null) {
                requestLocalNetworkPermission()
                invoke.resolve()
                return
            }
            // 后台恢复不能主动打开系统窗口；用户回到前台连接时再请求。
            if (activity.isFinishing || activity.isDestroyed ||
                (activity as? LifecycleOwner)?.lifecycle?.currentState
                    ?.isAtLeast(Lifecycle.State.RESUMED) != true
            ) {
                invoke.reject("请回到 Polaris 点击连接以授予 VPN 权限", ERR_VPN_PERMISSION_DENIED)
                return
            }
            pendingVpnPermission = invoke
            vpnPermissionCancelled = false
            startActivityForResult(invoke, intent, "vpnPermissionResult")
        } catch (e: Exception) {
            pendingVpnPermission = null
            Log.w(TAG, "打开 VPN 授权窗口失败", e)
            invoke.reject("无法打开 VPN 授权窗口：${e.message}", ERR_VPN_PERMISSION_DENIED)
        }
    }

    @ActivityCallback
    fun vpnPermissionResult(invoke: Invoke, result: ActivityResult) {
        if (pendingVpnPermission !== invoke) return
        pendingVpnPermission = null
        if (vpnPermissionCancelled) return
        try {
            if (result.resultCode == Activity.RESULT_OK && VpnService.prepare(activity) == null) {
                // 只回报授权，起核仍由 Rust 在检查本次连接未被取消后驱动。
                requestLocalNetworkPermission()
                invoke.resolve()
            } else {
                invoke.reject("VPN 授权已取消或未获允许，请再次点击连接重试", ERR_VPN_PERMISSION_DENIED)
            }
        } catch (e: Exception) {
            invoke.reject("无法确认 VPN 授权：${e.message}", ERR_VPN_PERMISSION_DENIED)
        }
    }

    /**
     * targetSdk 37 起局域网访问要运行期授权：关闭「绕过局域网」或节点在局域网时，内核以本应用身份直连。
     * 只在前台连接时顺带请求，结果不影响连接；拒绝后是否再弹由系统决定。后台起核不弹窗。
     */
    private fun requestLocalNetworkPermission() {
        // 申请失败只影响局域网访问，不能让已获准的 VPN 连接因此被拒。
        runCatching {
            val granted = ContextCompat.checkSelfPermission(activity, Manifest.permission.ACCESS_LOCAL_NETWORK) ==
                PackageManager.PERMISSION_GRANTED
            if (!needsLocalNetworkPermission(Build.VERSION.SDK_INT, granted) ||
                (activity as? LifecycleOwner)?.lifecycle?.currentState?.isAtLeast(Lifecycle.State.STARTED) != true
            ) return
            ActivityCompat.requestPermissions(activity, arrayOf(Manifest.permission.ACCESS_LOCAL_NETWORK), REQUEST_LOCAL_NETWORK)
        }.onFailure { Log.w(TAG, "local network permission request failed", it) }
    }

    private fun cancelVpnPermission() {
        val pending = pendingVpnPermission ?: return
        if (vpnPermissionCancelled) return
        vpnPermissionCancelled = true
        pending.reject("VPN 连接已取消", ERR_VPN_PERMISSION_DENIED)
    }

    override fun onDestroy(activity: AppCompatActivity) {
        cancelVpnPermission()
        pendingVpnPermission = null
        apkInstallFlow.destroy()?.reject("安装授权已中断，请再次点击安装重试")
        apkInstallFlow = ApkInstallPermissionFlow<Invoke>()
        clearApkPermissionTimeout()
        super.onDestroy(activity)
    }

    @Command
    fun reserveMainStart(invoke: Invoke) {
        val runId = invoke.parseArgs(MainStartReservationArgs::class.java).runId
        if (runId.isBlank() || runId.length > 128 || runId != runId.trim()) {
            invoke.reject("android: 起核身份无效", ERR_STARTUP_FAILED)
            return
        }
        val reserved = try {
            VpnBridge.reserveStart(runId) { AndroidNativeMain.reserveBridge(runId) }
        } catch (error: AndroidNativeAdmission.AdmissionClosed) {
            invoke.reject(error.message, if (error is AndroidNativeAdmission.CapacityClosed) AndroidNativeAdmission.CAPACITY_CODE else ERR_NATIVE_ADMISSION_CLOSED)
            return
        } catch (_: IllegalArgumentException) {
            invoke.reject("android: 主核身份不在原生准入域", ERR_STARTUP_FAILED)
            return
        } catch (_: IllegalStateException) {
            invoke.reject("android: 主核身份已被使用", ERR_STARTUP_FAILED)
            return
        }
        if (!reserved) {
            invoke.reject("Android 隧道已在运行或正在起停中", ERR_MAIN_BUSY_NO_BIRTH)
            return
        }
        try {
            invoke.resolve(JSObject().put("runId", runId))
        } catch (error: Throwable) {
            VpnBridge.releaseStart(runId)
            throw error
        }
    }

    @Command
    fun releaseMainStart(invoke: Invoke) {
        val runId = invoke.parseArgs(MainStartReservationArgs::class.java).runId
        VpnBridge.releaseStart(runId)
        invoke.resolve()
    }

    override fun onPause() {
        apkInstallFlow.paused()
        super.onPause()
    }

    override fun onResume() {
        super.onResume()
        apkInstallFlow.resumed()
        // AppCompat's lifecycle becomes RESUMED after its onResume dispatch has finished.
        apkPermissionHandler.post {
            if (installActivityResumed()) completeApkInstallPermission()
        }
    }

    /**
     * 起核：把 config-engine 产出的**那一份字符串**交给 libbox。
     *
     * VPN 授权由 [requestVpnPermission] 完成；此处再次检查，防止等待期间授权被撤销。授权失败与「起核失败」
     * （去查节点/网络）完全不同 ⇒ 单独一条腿、单独一个码，不压成 `STARTUP_FAILED`。
     */
    @Command
    fun start(invoke: Invoke) {
        val args = invoke.parseArgs(MainStartArgs::class.java)
        val cfg = args.configContent
        if (args.runId.isBlank() || args.runId.length > 128 || args.runId != args.runId.trim() ||
            !Regex("[0-9a-f]{64}").matches(args.configDigest) ||
            SystemStart.sha256(cfg.toByteArray(Charsets.UTF_8)) != args.configDigest ||
            (args.claim != null && (args.claim!!.isBlank() || args.claim!!.length > 8192))) {
            invoke.reject("android: 起核身份或配置摘要无效", ERR_STARTUP_FAILED)
            return
        }
        if (VpnService.prepare(activity) != null) {
            invoke.reject("Android 未授予 VPN 权限", ERR_VPN_PERMISSION_DENIED)
            return
        }
        try {
            MainDualModeEndpointTombstone.requireFreshBridgeEndpoint(cfg)
        } catch (error: DualModeEndpointTombstone.Retired) {
            // No VpnBridge request or native attempt exists yet. Rust may safely
            // allocate a new port and retry this same Start intent.
            invoke.reject(error.message, ERR_ENDPOINT_RETIRED)
            return
        } catch (error: DualModeEndpointTombstone.Invalid) {
            invoke.reject(error.message, ERR_STARTUP_FAILED)
            return
        }
        val nativeTicket = VpnBridge.reservedTicket(args.runId)
        if (nativeTicket == null) {
            invoke.reject("Android 起核准入已结束", ERR_MAIN_BUSY_NO_BIRTH)
            return
        }
        if (!VpnBridge.beginStart(MainStartRequest(cfg, args.runId, args.configDigest, args.claim, nativeTicket, args.lifecycleEvents), invoke)) {
            invoke.reject("Android 起核准入已结束", ERR_MAIN_BUSY_NO_BIRTH)
            return
        }
        try {
            ContextCompat.startForegroundService(
                activity,
                Intent(activity, PolarisVpnService::class.java),
            )
        } catch (e: Throwable) {
            // startForegroundService 自己就可能抛（后台启动限制 / 前台服务类型不被允许）。
            // 不接这一条 ⇒ 服务压根没起、也没人 resolve，Rust 侧只能等到超时 —— 那正是本批
            // 明令禁止的「静默没起来」。
            Log.e(TAG, "启动前台服务失败", e)
            VpnBridge.finishStart(e.message ?: e.toString())
        }
    }

    /**
     * 停核：要确定回执（与 Rust 侧 `kill_core_via_helper` 同构，停不掉就让调用方知道）。
     *
     * Rust 请求停核 = 应用的意图是「隧道应当断开」（用户点断开 / 重启前先停 / 退出收尾）⇒ 撤销
     * 系统发起起核的准入（[SystemStart.forget]），且**放在幂等早退之前**：本就没在跑时也要撤，
     * 否则一次「核已自己死掉 → 用户点断开」之后，系统下次拉起服务仍会把它连回去。
     * 重启腿随后的 `start` 成功会重新记下（[SystemStart.persistRuntime]），不丢自启能力。
     */
    @Command
    fun stop(invoke: Invoke) {
        // Record the user's disconnect against the current native owner before
        // bridge admission. Retired SystemStart may settle its bridge Start and
        // auto-close between beginStop and the Stop broadcast, or before its
        // reconnect marker is written. All admission results share this intent.
        runCatching {
            MainKernelAttemptRegistry.requestReconnectNoticeDismissal(
                { NativeReconnectNotice.owner(activity) },
                { NativeReconnectNotice.clearIfOwner(activity, it) },
            )
        }.onFailure { Log.e(TAG, "清理已断开连接的重连提醒失败", it) }
        cancelVpnPermission()
        SystemStart.forget(activity, "应用请求停核")
        when (VpnBridge.beginStop(invoke)) {
            VpnBridge.StopAdmission.AlreadyStopped -> {
                // 本就没在跑 ⇒ 幂等成功。停核腿必须是幂等的。
                invoke.resolve()
                return
            }
            VpnBridge.StopAdmission.Busy -> {
                invoke.reject("android: 主核关闭仍在进行，结果未知", "ANDROID_CORE_STOP_FAILED")
                return
            }
            VpnBridge.StopAdmission.Started -> Unit
        }
        BoxService.requestStop(activity)
    }

    /**
     * 起核前的内核闸门（`config_gate`）在 Android 上的取证腿。
     *
     * `Libbox.checkConfig` 做 decode + initialize（`box.New`，不 `Start`）；部分构造失败
     * 和 unstarted resource 的释放目前没有完整证明，因此 JNI 返回后仍保留 cleanupUnknown。
     * 生产配置的 `.srs` 解析不能放主线程；原生准入票在入队前保留。
     *
     * 返回约定：`{}`（无 `error` 键）= 内核收下；`{"error": "<e.message>"}` = 拒收。
     * **异常消息原样回传，绝不翻译或加前缀** —— Rust 侧 `parse_kernel_rejection` 的
     * `decode config: ` marker 就锚在这串的开头，加一个字都会把归因锚点破坏掉。
     */
    /** Read the loaded libbox, including old AARs which lack this method. */
    @Command
    fun tlsFingerprintCapabilities(invoke: Invoke) {
        Thread({
            try {
                LoadedLibboxIdentity.readAfterSetup(
                    ready = { PolarisApplication.isSetupComplete },
                    setup = { PolarisApplication.ensureSetup() },
                    completed = { (activity as? com.polaris2.app.MainActivity)?.notifyLibboxReady() },
                    read = {
                        val library = java.io.File(activity.applicationInfo.nativeLibraryDir, "libbox.so").canonicalFile
                        java.io.FileInputStream(library).use { input ->
                            val stat = android.system.Os.fstat(input.fd)
                            fun mappedIdentity(): Boolean = java.io.File("/proc/self/maps").useLines { lines ->
                                lines.any { line ->
                                    LoadedLibboxIdentity.matchesMapping(line, library.path, stat.st_ino, stat.st_dev)
                                }
                            }
                            require(mappedIdentity()) { "Loaded libbox device/inode does not match the opened file" }
                            fun digest(): String {
                                input.channel.position(0)
                                val hash = java.security.MessageDigest.getInstance("SHA-256")
                                val buffer = ByteArray(65536)
                                while (true) {
                                    val count = input.read(buffer)
                                    if (count < 0) break
                                    hash.update(buffer, 0, count)
                                }
                                return hash.digest().joinToString("") { "%02x".format(it.toInt() and 255) }
                            }
                            val before = digest()
                            val method = runCatching { Libbox::class.java.getMethod("tlsFingerprintCapabilities") }.getOrNull()
                            val document = method?.invoke(null) as? String
                            require((document?.toByteArray(Charsets.UTF_8)?.size ?: 0) <= 65536 && before == digest() && mappedIdentity() &&
                                android.system.Os.fstat(input.fd).let { it.st_dev == stat.st_dev && it.st_ino == stat.st_ino && it.st_size == stat.st_size && it.st_mtime == stat.st_mtime && it.st_ctime == stat.st_ctime }) {
                                "Loaded core identity changed or capability report exceeds budget"
                            }
                            invoke.resolve(JSObject().put("document", document ?: org.json.JSONObject.NULL).put("binarySha256", before))
                        }
                    },
                )
            } catch (error: Throwable) {
                invoke.reject("Loaded libbox TLS capabilities unavailable: " + (error.cause?.message ?: error.message))
            }
        }, "polaris-tls-capabilities").start()
    }

    @Command
    fun checkConfig(invoke: Invoke) {
        val cfg = invoke.parseArgs(CheckArgs::class.java).configContent
        try {
            AndroidNativeValidation.enqueue({ Thread(it, "polaris-check-config").start() }) { ticket ->
                val err = runCatching {
                    AndroidNativeValidation.check(ticket, cfg)
                }.exceptionOrNull()
                val result = JSObject()
                AndroidNativeAdmissionGate.ledger.validationOwner(ticket)?.let { result.put("tailscaleValidationEnvelope", it.toString()) }
                if (err != null) {
                    result.put("error", err.message ?: err.toString())
                    if (err is AndroidNativeAdmission.CapacityClosed) result.put("errorCode", AndroidNativeAdmission.CAPACITY_CODE)
                }
                invoke.resolve(result)
            }
        } catch (error: Throwable) {
            val result = JSObject().put("error", error.message ?: "android: checkConfig worker unavailable")
            if (error is AndroidNativeAdmission.CapacityClosed) result.put("errorCode", AndroidNativeAdmission.CAPACITY_CODE)
            invoke.resolve(result)
        }
    }

    // ── 不经桥起核（always-on / 开机 / 系统重拉）的对账与开机自启开关 ─────────────────────

    /** Observe the current ownerless VPN and register to reread on phase changes. */
    @Command
    fun systemStartStatus(invoke: Invoke) {
        val args = invoke.parseArgs(SystemStartStatusArgs::class.java)
        val result = JSObject()
        VpnBridge.systemStartPhase(args.lifecycleEvents)?.let { result.put("phase", it) }
        VpnBridge.systemStartTarget()?.let { result.put("runId", it.runId).put("birthNonce", it.birthNonce) }
        invoke.resolve(result)
    }

    /** Rust 接管正在跑的系统核，之后的设置改动和停核都走 App 自己起核的那条路。 */
    @Command
    fun adoptSystemStart(invoke: Invoke) {
        val target = invoke.parseArgs(MainExactTargetArgs::class.java).target()
        invoke.resolve(JSObject().put("adopted", VpnBridge.adoptSystemStart(target)))
    }

    /** Main-core ownership only. Caller must also prove temporary owners absent under its gate. */
    @Command
    fun mainCoreOwnership(invoke: Invoke) {
        val (state, runId) = MainKernelAttemptRegistry.snapshot()
        val result = JSObject().put("state", state)
        if (runId != null) result.put("runId", runId)
        invoke.resolve(result)
    }

    /** Exact-attempt fact only. A missing registry owner is not evidence that an old run exited. */
    @Command
    fun mainCoreExactStatus(invoke: Invoke) {
        val target = invoke.parseArgs(MainExactTargetArgs::class.java).target()
        invoke.resolve(exactResult(MainKernelAttemptRegistry.exactStatus(target)))
    }

    @Command
    fun applyTailnetRouteExclusions(invoke: Invoke) {
        val worker = Thread({
            var appliedBeforeReply = false
            try {
                val args = invoke.parseArgs(TailnetRouteArgs::class.java)
                check(args.positiveRoutes == (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU))
                val target = MainKernelExactTarget(args.runId, args.birthNonce)
                check(target.isValid() && args.nonce.length in 1..128)
                val graph = AndroidTunRouteGraph(args.incarnation, args.appliedRevision.toLong(), args.effectiveDigest, args.controlRevision.toLong())
                val attempt = MainKernelAttemptRegistry.ownerForDrain()?.attempt
                    ?.takeIf { it.runId == target.runId && it.birthNonce == target.birthNonce }
                val bridge = checkNotNull(attempt?.nativeTunForRouteUpdate())
                val applied = bridge.updateRoutes(graph, args.expected, args.target, args.deadlineElapsedMillis.toLong())
                if (applied == null) {
                    invoke.reject("android: the active core does not support route handover", "ANDROID_TUN_ROUTE_UNSUPPORTED")
                } else {
                    appliedBeforeReply = applied
                    invoke.resolve(JSObject().put("runId", target.runId).put("birthNonce", target.birthNonce)
                        .put("nonce", args.nonce).put("applied", applied))
                }
            } catch (failure: Throwable) {
                if (appliedBeforeReply || failure is NativeTunRouteUnconfirmed) {
                    invoke.reject("android: route handover was not confirmed", "ANDROID_TUN_ROUTE_UNKNOWN")
                } else {
                    invoke.reject("android: route handover was rejected before changing the interface", "ANDROID_TUN_ROUTE_RETAINED")
                }
            }
        }, "polaris-tun-route-update")
        runCatching { worker.start() }.onFailure {
            invoke.reject("android: route handover worker unavailable", "ANDROID_TUN_ROUTE_RETAINED")
        }
    }

    /** Future managed coordinator seam; never routes a mismatched target to the ordinary Stop path. */
    @Command
    fun stopMainCoreExact(invoke: Invoke) {
        val target = invoke.parseArgs(MainExactTargetArgs::class.java).target()
        val selected = MainKernelAttemptRegistry.exactCloseTarget(target)
        val owner = selected.owner
        if (owner == null) {
            invoke.resolve(exactResult(selected.result))
            return
        }
        val worker = Thread({
            val closeRequest = runCatching { owner.requestClose!!.invoke() }
            if (closeRequest.isFailure) {
                invoke.resolve(exactResult(MainKernelExactResult(target, "Unknown", "request-close-failed")))
            } else {
                runCatching { owner.attempt.released.get(8, TimeUnit.SECONDS) }
                val observed = MainKernelAttemptRegistry.exactStatus(target)
                // Native close and registry release, not the request itself, establish Closed.
                val result = if (observed.state == "AlreadyGone" && owner.attempt.released.isDone)
                    observed.copy(state = "Closed") else observed
                invoke.resolve(exactResult(result))
            }
        }, "polaris-exact-main-stop")
        runCatching { worker.start() }.onFailure {
            invoke.resolve(exactResult(MainKernelExactResult(target, "Unknown", "close-worker-unavailable")))
        }
    }

    private fun exactResult(result: MainKernelExactResult): JSObject = JSObject()
        .put("runId", result.target.runId)
        .put("birthNonce", result.target.birthNonce)
        .put("state", result.state)
        .also { response -> result.reason?.let { response.put("reason", it) } }

    /** Read-only status. Neither a missing ACK nor a timeout changes the gate or owner. */
    @Command
    fun legacyDrainStatus(invoke: Invoke) {
        val id = invoke.parseArgs(LegacyFenceArgs::class.java).fenceId
        invoke.resolve(LegacySystemStartFence.response(id))
    }

    /**
     * 写「开机自动连接」开关（Rust `auto_start_set` 的 Android 腿；真值住 Kotlin，因为开机那一刻
     * 只有 [BootReceiver] 在跑）。放工作线程：落盘是 I/O。失败 `reject` 不带码，Rust 侧原话回显到
     * 设置页那一行下面。
     */
    @Command
    fun setBootAutoConnect(invoke: Invoke) {
        val enabled = invoke.parseArgs(BootAutoConnectArgs::class.java).enabled
        Thread({
            try {
                SystemStart.setBootAutoConnect(activity, enabled)
                invoke.resolve()
            } catch (e: Throwable) {
                Log.w(TAG, "写开机自动连接开关失败", e)
                invoke.reject(e.message ?: e.toString())
            }
        }, "polaris-boot-flag").start()
    }

    /** 读「开机自动连接」开关。回包 `{"enabled": true|false}`，键名与 Rust `BootAutoConnectStatus` 由 A10 对拍。 */
    @Command
    fun bootAutoConnectStatus(invoke: Invoke) {
        Thread({
            try {
                val result = JSObject()
                result.put("enabled", SystemStart.bootAutoConnect(activity))
                invoke.resolve(result)
            } catch (e: Throwable) {
                Log.w(TAG, "读开机自动连接开关失败", e)
                invoke.reject(e.message ?: e.toString())
            }
        }, "polaris-boot-flag").start()
    }

    /** Rust 保存的配置或它确认已生效的状态变了，或小组件上点的分流策略处理完了：按新内容重画。 */
    @Command
    fun refreshQuickControls(invoke: Invoke) {
        QuickControls.onRoutingSettled(invoke.parseArgs(RefreshQuickControlsArgs::class.java).settledRouting)
        invoke.resolve()
    }

    @Command
    fun screenOrientation(invoke: Invoke) {
        val window = activity as? MainActivity
        if (window == null || window.isFinishing || window.isDestroyed) {
            invoke.reject("The screen orientation preference needs an active Polaris window")
            return
        }
        val args = invoke.parseArgs(ScreenOrientationArgs::class.java)
        val enabled = window.screenOrientation(args.followScreenOrientation)
        invoke.resolve(JSObject().apply { put("followScreenOrientation", enabled) })
    }

    // ── 系统自动备份开关（设置 → 通用「系统备份」）────────────────────────────────

    /**
     * 写「系统备份」开关（Rust `system_backup_set`）。真值住 Kotlin 的 `noBackupFilesDir`：系统做备份时
     * 只有 [PolarisBackupAgent] 在跑（受限模式、Rust 不在），它读的就是这一份。放工作线程：落盘是 I/O。
     */
    @Command
    fun setSystemBackup(invoke: Invoke) {
        val enabled = invoke.parseArgs(SystemBackupArgs::class.java).enabled
        Thread({
            try {
                PolarisBackupAgent.setEnabled(activity, enabled)
                invoke.resolve()
            } catch (e: Throwable) {
                Log.w(TAG, "写系统备份开关失败", e)
                invoke.reject(e.message ?: e.toString())
            }
        }, "polaris-backup-flag").start()
    }

    /** 读「系统备份」开关。回包 `{"enabled": true|false}`，键名与 Rust `SystemBackupStatus` 由 A10 对拍。 */
    @Command
    fun systemBackupStatus(invoke: Invoke) {
        Thread({
            try {
                val result = JSObject()
                result.put("enabled", PolarisBackupAgent.isEnabled(activity))
                invoke.resolve(result)
            } catch (e: Throwable) {
                Log.w(TAG, "读系统备份开关失败", e)
                invoke.reject(e.message ?: e.toString())
            }
        }, "polaris-backup-flag").start()
    }

    // ── W-09b：已装应用枚举（自定义应用分流的包名来源）──────────────────────────
    //
    // 为什么非有这条腿不可：`CustomAppPreset` 只带 `processNames`（桌面语义的进程名，
    // 用户填的是 "Netflix" / "chrome.exe"），而 Android 侧 `addDisallowedApplication` 认的是
    // applicationId。`crates/config-engine/src/user_config/app_rules_preset.rs` 里自定义预设的
    // `package_names` 因此恒空 —— 「自定义应用设成直连」在 Android 上一条规则都命不中，
    // 而且是**静默**的（那个 API 对不认识的包名抛 NameNotFoundException，catch 掉就没了）。
    // 补的正是「包名从哪儿来」这一格。

    /**
     * 枚举**用户可见的**已装应用（= 有启动器图标的那些），供「自定义应用」的表单挑包名。
     *
     * # 取材面：带 LAUNCHER 的 activity，不是全部已装包
     *
     * 判据是 `Intent(ACTION_MAIN) + CATEGORY_LAUNCHER` 的 `queryIntentActivities` —— 它返回的
     * 恰好是「用户能在桌面点开的应用」，也就是用户在分流界面上认得出来的那批。无界面的服务、
     * 输入法、系统组件不在其中，那正是本命令**不要** `QUERY_ALL_PACKAGES` 的理由
     * （路线声明见 [PACKAGE_VISIBILITY_ROUTE]）。
     *
     * # 不带图标（如实登记的射程收窄）
     *
     * 回包只有 `label` / `packageName` / `system` 三列，**没有图标**。一台普通手机有 100+ 个带
     * 启动器图标的应用，每个图标转 base64 进 JSON 是几十 KB 起步 —— 这条命令会从「一次几十 KB
     * 的往返」变成「几 MB 的往返」，而它跑在 Tauri 的 IPC 上。要图标的正解是另开一条
     * 「按包名取一个图标」的命令、由列表按需拉取，不是把整包塞进这一条。
     *
     * 回包：`{"apps": [{label, packageName, system}, …]}`。键名与 Rust `InstalledAppsResponse` /
     * `InstalledApp` 的 serde 字段逐字对齐，由 `scripts/check-android-bridge.mjs` 的 A10（顶层）
     * 与 A12（元素）双向对拍 —— 任一侧改名，门当场红。
     *
     * 放工作线程：`queryIntentActivities` 是一次到 `package_manager` 的 binder 往返，且要为每个
     * 结果 `loadLabel`（读对方 APK 的资源）。主线程上做这件事正是本类头注那条承重约束要挡的形态。
     */
    @Command
    fun listInstalledApps(invoke: Invoke) {
        Thread({
            try {
                val apps = JSArray()
                for (entry in launcherApps()) apps.put(entry)
                val result = JSObject()
                result.put("apps", apps)
                invoke.resolve(result)
            } catch (e: Throwable) {
                // 读不到就说读不到。**绝不 resolve 一个空列表** —— 那与「这台机器上真的没有
                // 第三方应用」不可区分，而后者几乎不可能，前者（包可见性没声明对）很可能。
                Log.w(TAG, "枚举已装应用失败", e)
                invoke.reject(e.message ?: e.toString())
            }
        }, "polaris-installed-apps").start()
    }

    // ── W-21：把下载好的 APK 交给系统安装器 ──────────────────────────────────────
    //
    // 分工：**下载归 Rust**（`update_download` 已经带三级完整性判据 + 单飞闸 + 进度事件，落到
    // `app_cache_dir()/updates/`，那就是应用私有目录），**交付归 Kotlin**（FileProvider 授一个
    // 一次性 read 权限 + ACTION_VIEW）。Kotlin 侧再写一份下载就是第二份真值。

    /**
     * 把已下载的 APK 交给系统安装器。
     *
     * # 三条会「什么都不发生」的路，逐条给码而不是吞掉
     *
     * | 情形 | 回包 `reason` | 用户的下一步 |
     * |---|---|---|
     * | 安装前授权已撤销（API 26+ 按应用授权） | [REASON_UNKNOWN_SOURCES_DENIED] | 再次点击安装请求授权 |
     * | 本机没有能处理安装 intent 的组件 | [REASON_NO_INSTALLER] | 本机装不了，去别处装 |
     * | 路径不在应用私有 cache 目录里 | [REASON_NOT_APP_PRIVATE] | 这是接线错误，不是用户能修的 |
     * | 路径上没有这个文件 | [REASON_PACKAGE_MISSING] | 先下载 |
     *
     * 🔴 **不许静默失败**是本条腿的承重约束：`startActivity` 在没授权时不会抛异常，系统只是
     * 不装（或弹一个不说原因的框），于是「点了更新什么都没发生」。故授权判据必须在
     * `startActivity` **之前**用 `canRequestPackageInstalls()` 显式问一次，并把答案带回 Rust。
     * 判据在 `src-tauri/tests/android_native_surface_wiring.rs`（安装器不静默失败门）。
     *
     * # 安装器只响应用户操作
     *
     * 用户点击「安装」才会调用本命令。授权设置由 [requestApkInstallPermission] 独立等待；本命令只交付
     * 已授权的包，且再次检查授权，防止两条命令之间权限被撤销。
     *
     * # 为什么不用 `PackageInstaller` 会话式
     *
     * 会话式要自己起一个 `IntentSender` 接收器、自己处理 `STATUS_PENDING_USER_ACTION`，
     * 换来的能力（后台流式写入、静默更新）本仓一样都用不上：包已经在盘上，且我们没有
     * device owner 权限，最终照样要弹系统确认框。ACTION_VIEW 少一整套状态机，
     * 失败面也小 —— 这是刻意选的窄路，不是不知道有另一条。
     *
     * 回包：`{"handedOff": bool, "reason": string?}`（成功时无 `reason` 键 ——
     * `JSONObject.put(key, null)` 会删键，Rust 侧 `#[serde(default)]` 收）。
     */
    @Command
    fun installApk(invoke: Invoke) {
        val args = invoke.parseArgs(InstallApkArgs::class.java)
        activity.runOnUiThread {
            if (System.currentTimeMillis() >= args.expiresAtEpochMs ||
                !installActivityResumed() || pendingVpnPermission != null || !apkInstallFlow.beginInstall()
            ) {
                invoke.reject("请回到应用完成当前安装操作后重试")
                return@runOnUiThread
            }
            try {
                val outcome = handOffToSystemInstaller(args.apkPath, args.expiresAtEpochMs)
                apkInstallFlow.finishInstall(outcome.handedOff)
                val result = JSObject()
                result.put("handedOff", outcome.handedOff)
                result.put("reason", outcome.reason)
                invoke.resolve(result)
            } catch (e: Throwable) {
                apkInstallFlow.finishInstall(false)
                // 走到这里说明连「为什么交不出去」都没算出来（FileProvider 授权面没配、
                // canonicalFile 触到 I/O 错误…）。原样回传，Rust 侧会落成一个有原因的失败 ——
                // 吞掉它就又回到「点了更新什么都没发生」。
                Log.e(TAG, "交系统安装器失败", e)
                invoke.reject(e.message ?: e.toString())
            }
        }
    }

    private var apkInstallFlow = ApkInstallPermissionFlow<Invoke>()
    private val apkPermissionHandler = Handler(Looper.getMainLooper())
    private var apkPermissionTimeout: Runnable? = null

    /** This command only grants permission; the waiting user click still owns installation. */
    @Command
    fun requestApkInstallPermission(invoke: Invoke) {
        val args = invoke.parseArgs(ApkInstallPermissionArgs::class.java)
        activity.runOnUiThread {
            val remaining = (args.expiresAtEpochMs - System.currentTimeMillis()).coerceAtMost(90_000L)
            if (remaining <= 0 || !installActivityResumed()) {
                invoke.reject("安装授权请求已过期或应用不在前台，请重试")
                return@runOnUiThread
            }
            if (pendingVpnPermission != null ||
                !apkInstallFlow.beginPermission(invoke, SystemClock.elapsedRealtime() + remaining)
            ) {
                invoke.reject("系统授权或安装窗口已打开，请先完成当前操作")
                return@runOnUiThread
            }
            try {
                if (canInstallPackages()) {
                    completeApkInstallPermission(invoke)
                    return@runOnUiThread
                }
                val timeout = Runnable {
                    apkInstallFlow.expire(invoke, SystemClock.elapsedRealtime())?.let {
                        clearApkPermissionTimeout()
                        it.reject("等待安装授权超时，请完成授权后再次点击安装")
                    }
                }
                apkPermissionTimeout = timeout
                apkPermissionHandler.postDelayed(timeout, remaining)
                openUnknownSourcesSettings(invoke)
            } catch (e: ActivityNotFoundException) {
                apkInstallFlow.takeReturned(invoke)
                clearApkPermissionTimeout()
                resolveApkInstallPermission(invoke, false, REASON_UNKNOWN_SOURCES_NO_SETTINGS)
            } catch (e: Exception) {
                apkInstallFlow.takeReturned(invoke)
                clearApkPermissionTimeout()
                invoke.reject("无法打开或确认安装授权：${e.message}")
            }
        }
    }

    @ActivityCallback
    fun apkInstallPermissionResult(invoke: Invoke, @Suppress("UNUSED_PARAMETER") result: ActivityResult) {
        // Settings has no reliable RESULT_OK contract. Query the actual permission on return.
        if (installActivityResumed()) completeApkInstallPermission(invoke)
    }

    private fun completeApkInstallPermission(invoke: Invoke? = null) {
        val pending = apkInstallFlow.takeReturned(invoke) ?: return
        clearApkPermissionTimeout()
        if (SystemClock.elapsedRealtime() >= pending.deadline) {
            pending.invoke.reject("等待安装授权超时，请再次点击安装")
            return
        }
        try {
            val granted = canInstallPackages()
            if (SystemClock.elapsedRealtime() >= pending.deadline) {
                pending.invoke.reject("等待安装授权超时，请再次点击安装")
                return
            }
            resolveApkInstallPermission(
                pending.invoke,
                granted,
                if (granted) null else REASON_UNKNOWN_SOURCES_DENIED,
            )
        } catch (e: Exception) {
            pending.invoke.reject("无法确认安装授权：${e.message}")
        }
    }

    private fun clearApkPermissionTimeout() {
        apkPermissionTimeout?.let(apkPermissionHandler::removeCallbacks)
        apkPermissionTimeout = null
    }

    private fun resolveApkInstallPermission(invoke: Invoke, granted: Boolean, reason: String? = null) {
        val result = JSObject()
        result.put("granted", granted)
        result.put("reason", reason)
        invoke.resolve(result)
    }

    private fun canInstallPackages(): Boolean = Build.VERSION.SDK_INT < Build.VERSION_CODES.O ||
        activity.packageManager.canRequestPackageInstalls()

    private fun installActivityResumed(): Boolean = !activity.isFinishing && !activity.isDestroyed &&
        (activity as? LifecycleOwner)?.lifecycle?.currentState?.isAtLeast(Lifecycle.State.RESUMED) == true

    // ── 上面两条命令的实现腿（**刻意放在 `@Command` 方法体之外**）────────────────
    //
    // `scripts/check-android-bridge.mjs` 的 A10 拿的是 `@Command` 方法体里**全部**深度的
    // `put("键")`，与 Rust 回包类型的 serde 字段面逐条对拍。把逐条目的 `put` 写进命令体，
    // A10 就会拿元素的键去比顶层结构体的字段面 —— 判据打在错的对象上。
    // 分出来之后：顶层由 A10 守（`apps` / `handedOff` / `reason`），元素由 A12 守
    // （`installedApp` ⇄ Rust `InstalledApp`，函数名与结构体名同源，不维护映射表）。

    /** [handOffToSystemInstaller] 的结局：交出去了没有 + 没交出去的**原因码**。 */
    private class Handoff(val handedOff: Boolean, val reason: String?)

    /** 已装应用列表（按显示名排序、按包名去重、剔除本应用自己）。 */
    private fun launcherApps(): List<JSObject> {
        val pm = activity.packageManager
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val resolved = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            pm.queryIntentActivities(intent, PackageManager.ResolveInfoFlags.of(0L))
        } else {
            // minSdk = 24 ⇒ 这一支是真的会跑的，不是形式主义。
            @Suppress("DEPRECATION")
            pm.queryIntentActivities(intent, 0)
        }
        val seen = HashSet<String>()
        val out = ArrayList<JSObject>()
        for (info in resolved) {
            val pkg = info.activityInfo?.packageName ?: continue
            // 本应用不进候选：「把自己排除出隧道」是 VpnService 那侧的事
            // （`addDisallowedApplication(自己)`），不该让用户在分流列表里再选一次。
            if (pkg == activity.packageName) continue
            // 一个包可以有多个带 LAUNCHER 的 activity（多入口应用），按包名去重。
            if (!seen.add(pkg)) continue
            out.add(installedApp(pm, info))
        }
        out.sortWith(
            compareBy(
                { it.optString("label").lowercase(Locale.ROOT) },
                { it.optString("packageName") },
            ),
        )
        if (out.isEmpty()) {
            // 空列表在这条腿上几乎必然是**声明问题**而不是事实：targetSdk ≥ 30 时包可见性过滤
            // 生效，`<queries>` 没声明对就恰好长这样（不报错、不抛异常）。留一行能归因的日志。
            Log.w(
                TAG,
                "已装应用枚举为空（包可见性路线=$PACKAGE_VISIBILITY_ROUTE）—— targetSdk≥30 上" +
                    "这通常是 AndroidManifest 的 <queries> 没生效，而不是机器上真的没有应用",
            )
        }
        return out
    }

    /**
     * 一条已装应用的回包元素。
     *
     * 键名 ⇄ Rust `InstalledApp` 的 serde 字段面由 A12 双向对拍；函数名 `installedApp` 与结构体名
     * `InstalledApp` 是**同一个名字**，这条配对因此不需要任何映射表 —— 任一侧改名，A12 的 FLOOR
     * 会因为配对数掉到 0 而转红。
     *
     * `system` 是给渲染端分组用的（系统应用与第三方应用混在一张表里很难挑）；后端不消费它。
     */
    private fun installedApp(pm: PackageManager, info: ResolveInfo): JSObject {
        val entry = JSObject()
        entry.put("label", info.loadLabel(pm).toString())
        entry.put("packageName", info.activityInfo.packageName)
        entry.put(
            "system",
            (info.activityInfo.applicationInfo.flags and ApplicationInfo.FLAG_SYSTEM) != 0,
        )
        return entry
    }

    /** [installApk] 的实现腿（结局表见该命令的文档）。 */
    private fun handOffToSystemInstaller(apkPath: String, expiresAtEpochMs: Long): Handoff {
        val apk = File(apkPath).canonicalFile
        val cacheRoot = activity.cacheDir.canonicalFile
        // 🔴 只认应用私有 cache 目录下的包。**这一条前缀判据是唯一的落点约束** ——
        // 别指望 FileProvider 的配置替它把关：`res/xml/file_paths.xml` 的授权面**宽于** APK 落点，
        // 除了 `<cache-path>` 还有一条 `<external-path name="my_images" path="." />`（Tauri 模板
        // 带来的），那把整个共享外部存储根也声明进了同一个 provider。所以对 `/sdcard/x.apk`
        // 这种路径，`getUriForFile` 会**正常返回**一个 content:// URI，不会抛
        // IllegalArgumentException —— 把「FileProvider 已经拦住了」当成理由，等于把这条判据的
        // 必要性说没了，而删掉它之后非私有落点会被真的授出去。
        //
        // 为什么需要这条：本命令的入参最终来自一次 IPC。接受任意路径 = 把「给系统安装器授哪个
        // 文件的读权限」交给调用方决定。`canonicalFile` 先做符号链接归一化（两端都做），
        // `..` 逃逸在这一步就死了。
        // 判据：`src-tauri/tests/android_native_surface_wiring.rs` 的
        // `installer_refuses_packages_outside_the_private_cache`（含极性对照）。
        if (!apk.path.startsWith(cacheRoot.path + File.separator)) {
            Log.e(TAG, "拒绝交付：APK 不在应用私有目录里（${apk.path}）")
            return Handoff(false, REASON_NOT_APP_PRIVATE)
        }
        if (!apk.isFile) {
            Log.e(TAG, "拒绝交付：APK 不存在（${apk.path}）")
            return Handoff(false, REASON_PACKAGE_MISSING)
        }

        // 🔴 授权判据必须在 startActivity **之前**：没授权时 startActivity 不抛异常，
        // 系统只是不装 —— 那就是「点了更新什么都没发生」，本批明令禁止的形态。
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            !activity.packageManager.canRequestPackageInstalls()
        ) {
            return Handoff(false, REASON_UNKNOWN_SOURCES_DENIED)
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
            Handoff(true, null)
        } catch (e: ActivityNotFoundException) {
            Log.e(TAG, "本机没有能处理 APK 安装 intent 的组件", e)
            Handoff(false, REASON_NO_INSTALLER)
        }
    }

    /** Permission settings only. The result/resume path observes permission, never installs. */
    private fun openUnknownSourcesSettings(invoke: Invoke) {
        val intent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES)
            .setData(Uri.parse("package:${activity.packageName}"))
        startActivityForResult(invoke, intent, "apkInstallPermissionResult")
    }

    // ── 数据面：连接列表 + 流量统计 ──────────────────────────────────────────────
    //
    // 三命令一组（open / poll / close），每组对应一条 libbox 命令通道，与桌面的
    // 「建流 → recv → drop 流」逐条同构（`runtime/stats/relay.rs`）。实现与判据见
    // `StatsBridge.kt` 与 `~/docs/polaris/design/polaris-android-dataplane-2026-09-04.md`。
    //
    // 六个方法体一律「立刻返回 + 由 StatsBridge 的 worker 线程结账」，理由同本类的承重约束：
    // `@Command` 跑在主线程，而 poll 是**长轮询**（最多停 900ms 等帧）。

    /** 建 stats 流（libbox `CommandStatus`）。 */
    @Command
    fun statsOpen(invoke: Invoke) {
        StatsBridge.statsStream.open { err ->
            if (err == null) invoke.resolve() else invoke.reject(err)
        }
    }

    /** 取 stats 帧。 */
    @Command
    fun statsPoll(invoke: Invoke) {
        val after = invoke.parseArgs(PollArgs::class.java).after
        StatsBridge.statsStream.poll(after) { invoke.resolve(it) }
    }

    /** 收 stats 流（对应桌面「门关 ⇒ drop 流」）。 */
    @Command
    fun statsClose(invoke: Invoke) {
        StatsBridge.statsStream.close()
        invoke.resolve()
    }

    /** 建连接流（libbox `CommandConnections`）。 */
    @Command
    fun connectionsOpen(invoke: Invoke) {
        StatsBridge.connectionsStream.open { err ->
            if (err == null) invoke.resolve() else invoke.reject(err)
        }
    }

    /** 取连接事件帧。 */
    @Command
    fun connectionsPoll(invoke: Invoke) {
        val after = invoke.parseArgs(PollArgs::class.java).after
        StatsBridge.connectionsStream.poll(after) { invoke.resolve(it) }
    }

    /** 收连接流。 */
    @Command
    fun connectionsClose(invoke: Invoke) {
        StatsBridge.connectionsStream.close()
        invoke.resolve()
    }

    companion object {
        private const val TAG = "PolarisVpnPlugin"

        /** 与 Rust `runtime/proxy::code::VPN_PERMISSION_DENIED` 逐字对齐。 */
        const val ERR_VPN_PERMISSION_DENIED = "VPN_PERMISSION_DENIED"
        // 低于 0x10000，不与 ActivityResultRegistry 的请求码相撞；结果不回读。
        private const val REQUEST_LOCAL_NETWORK = 0x4c4e

        /** 与 Rust `runtime/proxy::code::STARTUP_FAILED` 逐字对齐。 */
        const val ERR_STARTUP_FAILED = "STARTUP_FAILED"
        const val ERR_ENDPOINT_RETIRED = "API_ENDPOINT_RETIRED"
        const val ERR_MAIN_BUSY_NO_BIRTH = "ANDROID_MAIN_BUSY_NO_BIRTH"
        const val ERR_NATIVE_ADMISSION_CLOSED = "ANDROID_NATIVE_ADMISSION_CLOSED"

        /**
         * 包可见性路线（Android 11 / API 30 起的 package visibility filtering）——
         * **本仓走 `<queries>`，不要 `QUERY_ALL_PACKAGES`**。
         *
         * # 事实前提（不是选型偏好，是 API 约束）
         *
         * `app/build.gradle.kts` 里 `targetSdk = 37`（≥ 30）⇒ 包可见性过滤**生效**：
         * `queryIntentActivities` / `getInstalledPackages` 只返回「对本应用可见」的那部分包，
         * 而默认可见集**不含**普通第三方应用。什么都不声明的后果不是编译错、不是运行时异常，
         * 是真机上拿到一个**空列表** —— 而在低 targetSdk 的旧机器/某些模拟器上它反而是满的，
         * 这正是这条坑容易被「本地看着好好的」放过去的原因。
         *
         * # 两条路，为什么选窄的
         *
         * | 路线 | 拿到什么 | 代价 |
         * |---|---|---|
         * | `<queries>` + 带 LAUNCHER 的 intent | 用户能在桌面点开的应用 —— 恰好是分流要选的集合 | 无 |
         * | `QUERY_ALL_PACKAGES` 权限 | 全部已装包（含无界面服务 / 输入法 / 系统组件） | Play 视为敏感权限需单独说明；把权限画像整体放宽 |
         *
         * 本仓走 GitHub Releases 分发、不上架，Play 的审核成本对我们不存在 —— **但权限画像仍按
         * 最小必要**：分流列表要的就是「有启动器图标的应用」，`QUERY_ALL_PACKAGES` 多拿到的那部分
         * 在这个界面上一条都用不上。多要一个敏感权限换零收益是纯负债。
         *
         * # 这个常量不是注释，是**判据物**
         *
         * `src-tauri/tests/android_native_surface_wiring.rs` 的包可见性门读它，并要求它与
         * `AndroidManifest.xml` 的事实一致：取 `queries-launcher` ⇒ manifest 必须有带
         * MAIN + LAUNCHER 的 `<queries>` 且**不得**声明 `QUERY_ALL_PACKAGES`；取
         * `query-all-packages` ⇒ 反过来。写一句注释说「我们走 queries」与 manifest 里真的写了
         * 什么，是两份可以各自漂的东西；写成常量之后它们被一道门钉在一起。
         */
        const val PACKAGE_VISIBILITY_ROUTE = "queries-launcher"

        /** APK 的 MIME —— 系统安装器就是靠它认领 `ACTION_VIEW` 的。 */
        const val APK_MIME = "application/vnd.android.package-archive"

        /** 从设置返回后仍未授予，或安装前授权已经撤销。 */
        const val REASON_UNKNOWN_SOURCES_DENIED = "unknown-sources-denied"

        /** 没授予，且连那一页都打不开（定制 ROM 摘掉了那个 Activity）。 */
        const val REASON_UNKNOWN_SOURCES_NO_SETTINGS = "unknown-sources-settings-unavailable"

        /** 给的路径不在应用私有 cache 目录里 —— 接线错误，不是用户能修的。 */
        const val REASON_NOT_APP_PRIVATE = "package-not-app-private"

        /** 路径上没有这个文件（多半是还没下载 / 下载被清理了）。 */
        const val REASON_PACKAGE_MISSING = "package-missing"

        /** 本机没有能处理 APK 安装 intent 的组件。 */
        const val REASON_NO_INSTALLER = "no-installer-activity"
    }
}

/**
 * 桥的进程级交接点：`@Command` 存 `Invoke` + 本次配置，`BoxService` 的工作线程取出并结账。
 *
 * # 为什么是进程级单例而不是把 `Invoke` 传给 Service
 *
 * `startForegroundService` 只能递 `Intent`（Parcelable 载荷），而 `Invoke` 持的是两个回调 id 与
 * 一个闭包，跨 `Intent` 传不了；生产规模配置几百 KB 也不该塞进 Binder 事务（`TransactionTooLarge`）。
 * 进程级单例是唯一的接法，与 `PolarisApplication` 同构（Go 侧回调也是靠它拿 Context）。
 *
 * # 状态机
 *
 * `Stopped → Starting → Started → Stopping → Stopped`，与 [`ServiceState`] 同名同义但**不是**
 * 第二份真值：这里存的是「桥欠着谁一个回执」，`BoxService.state` 存的是「服务自己走到哪一步」。
 * 桥必须自己记一份，否则「起核请求还没送到服务」这一小段窗口里 `BoxService` 还是 `Stopped`，
 * 第二次 `start` 会被放行、于是两个 `Invoke` 抢同一条链路。
 */
internal object LegacySystemStartFence {
    private val processNonce = UUID.randomUUID().toString()
    private val gate = LegacyAdmissionFence(
        detachPending = { VpnBridge.detachPendingForFence() },
        bridgeIdle = { VpnBridge.idleForFence() },
        currentOwner = { MainKernelAttemptRegistry.ownerForDrain() },
    )

    fun <T> admit(action: () -> T): T? = gate.admit(action)
    fun <T> admitWithDecision(action: () -> T): LegacyAdmissionFence.Admission<T> =
        gate.admitWithDecision(action)

    fun <Request, T> admitCurrentRequest(request: Request?, currentRequest: () -> Request?, action: () -> T): LegacyAdmissionFence.Admission<T?> =
        gate.admitCurrentRequest(request, currentRequest, action)
    fun requireOpen() = gate.requireOpen()

    /** Internal primitive; a future coordinator must call this before publishing Preparing. */
    fun beginAndDrain(id: String) {
        val begun = gate.begin(id)
        begun.pendingToReject?.let { pending ->
            runCatching { pending.reject("android: legacy 起核被受管迁移屏障接管", PolarisVpnPlugin.ERR_STARTUP_FAILED) }
                .onFailure { Log.e("PolarisLegacyFence", "旧桥请求回执投递失败", it) }
        }
        begun.ownerToClose?.let { owner ->
            Thread({
                runCatching { owner.requestClose?.invoke() ?: error("exact close unavailable") }
                    .onFailure { Log.e("PolarisLegacyFence", "确切主核关闭失败：${owner.attempt.runId}", it) }
            }, "polaris-legacy-drain").start()
        }
    }

    fun response(id: String, waitSeconds: Long = 0): JSObject {
        val status = if (waitSeconds == 0L) gate.status(id)
        else gate.await(id, waitSeconds, TimeUnit.SECONDS)
        val result = JSObject()
            .put("fenceId", status.fenceId)
            .put("processNonce", processNonce)
            .put("state", status.state)
        status.runId?.let { result.put("runId", it) }
        status.closedRunId?.let { result.put("closedRunId", it) }
        status.reason?.let { result.put("reason", it) }
        return result
    }
}

internal object VpnBridge {
    private const val TAG = "PolarisVpnBridge"

    private data class StartSettlement(
        val invoke: Invoke?,
        val request: MainStartRequest?,
        val failure: String?,
        val systemStarted: Boolean,
    )

    private var pendingStart: Invoke? = null
    private var pendingStop: Invoke? = null
    private var starting = false
    private var stopping = false

    /**
     * 本次起核要交给内核的配置。
     *
     * **唯一来源是 Rust 侧 config-engine 的产出**（经 `start` 命令的 `configContent` 参数进来），
     * 与落盘那一份是**同一个字符串**，不是两次序列化 ⇒ 诊断包里的那份与内核实际吃的那份
     * 不可能漂。Kotlin 侧不解析、不改写、不兜底 —— 一旦这里出现任何硬编码配置，就又有了第二份
     * 真值（`scripts/check-android-bridge.mjs` 的 A4 断言正是守这件事）。
     *
     * 系统起核使用 [SystemStart.load] 读取上次通过原生就绪检查的配置。
     */
    @Volatile
    private var request: MainStartSlot? = null

    /** 起核是否已经成功过一次（`is_alive` 的桥侧真值；见 Rust `android_bridge::core_started`）。 */
    @Volatile
    var running: Boolean = false
        private set

    /** System-owned attempt, retained until its exact close completes. */
    private var systemAttempt: MainKernelAttempt<*>? = null
    /** Rust 已接管 [systemAttempt]。 */
    private var systemAdopted = false
    private var systemStatusEvents: Channel? = null

    /** 小组件上点的分流策略，Rust 还没起来时先记在这里。 */
    private var waitingRouting: String? = null

    fun reserveStart(runId: String, reserveNative: () -> AndroidNativeAdmission.Ticket): Boolean =
        LegacySystemStartFence.admit {
            if (!MainKernelAttemptRegistry.isVacant() || !idleForFence()) false
            else {
                // A serializes Start admission; R and B are free while the ledger books the ticket.
                val ticket = reserveNative()
                synchronized(this) {
                    starting = true
                    request = MainStartReservation(runId, ticket)
                }
                true
            }
        } ?: false

    @Synchronized
    fun reservedTicket(runId: String): AndroidNativeAdmission.Ticket? =
        (request as? MainStartReservation)?.takeIf { it.runId == runId && !it.revoked }?.nativeTicket

    @Synchronized
    fun releaseStart(runId: String) {
        val reservation = request as? MainStartReservation ?: return
        if (reservation.runId != runId) return
        AndroidNativeMain.cancelBeforeBirth(reservation.nativeTicket)
        request = null
        starting = false
    }

    fun beginStart(startRequest: MainStartRequest, invoke: Invoke): Boolean =
        LegacySystemStartFence.admit {
            synchronized(this) {
                if (stopping || reservedTicket(startRequest.runId) != startRequest.nativeTicket) false
                else {
                    request = startRequest
                    pendingStart = invoke
                    true
                }
            }
        } ?: false

    /**
     * 服务在**没有桥调用**的情况下被拉起（always-on / 开机接收器 / 系统重拉）。只做记账：让桥知道
     * 此刻有一个起核在飞（挡住并发的 `start`），且这个核不是本桥起的。`false` = 桥此刻不空闲。
     */
    fun beginSystemStart(attempt: MainKernelAttempt<*>): Boolean = LegacySystemStartFence.admit {
        synchronized(this) {
            if (running || starting || stopping || systemAttempt != null) false
            else {
                starting = true
                systemAttempt = attempt
                systemAdopted = false
                true
            }
        }
    } ?: false

    /** Called only under the fence's A lock. The Invoke is delivered after A is released. */
    @Synchronized
    fun detachPendingForFence(): Invoke? {
        (request as? MainStartReservation)?.let { request = it.copy(revoked = true) }
        val pending = pendingStart
        if (pending != null) {
            request?.nativeTicket?.let(AndroidNativeMain::cancelBeforeBirth)
            pendingStart = null
            starting = false
            request = null
        }
        return pending
    }

    @Synchronized
    fun idleForFence(): Boolean = !starting && !stopping && !running && pendingStart == null && systemAttempt == null

    @Synchronized
    fun systemStartPhase(events: Channel? = null): String? {
        if (events != null) {
            systemStatusEvents = events
            deliverRouting()
        }
        val attempt = systemAttempt ?: return null
        return when {
            attempt.closeFailure() != null -> "unavailable"
            stopping || attempt.revoked || (!starting && !running) -> "closing"
            running -> "ready"
            else -> "starting"
        }
    }

    @Synchronized
    fun systemStartTarget(): MainKernelExactTarget? =
        systemAttempt?.let { MainKernelExactTarget(it.runId, it.birthNonce) }

    /** 只有这一轮此刻仍在跑才算数。 */
    @Synchronized
    fun adoptSystemStart(target: MainKernelExactTarget): Boolean {
        if (systemStartTarget() != target || systemStartPhase() != "ready") return false
        systemAdopted = true
        return true
    }

    /**
     * 请 Rust 切换分流策略。`false` 表示要打开 App：Rust 还没在跑，或在跑的核由系统拉起、
     * Rust 还没接管，只能存给下次连接。
     */
    @Synchronized
    fun requestRouting(mode: String): Boolean {
        waitingRouting = mode
        return deliverRouting() && (systemAttempt == null || systemAdopted)
    }

    private fun deliverRouting(): Boolean {
        val channel = systemStatusEvents ?: return false
        val mode = waitingRouting ?: return true
        waitingRouting = null
        Handler(Looper.getMainLooper()).post {
            runCatching { channel.sendObject(mapOf("setRouting" to mode)) }
                .onFailure { Log.e(TAG, "切换分流策略的请求投递失败", it) }
        }
        return true
    }

    /**
     * 服务不在 `Stopped`、这一次起核意图走不下去时的结账：**只**结掉待决的桥回执（若有）。
     *
     * 与 [finishStart] 分开的理由：那个方法会把 `running` 改成 `false`。系统在隧道已经在跑时再发一次
     * 起服务意图（always-on 重申）是常态，没有任何人欠回执 —— 那时把 `running` 清掉，之后 Rust 的
     * `stop` 会被判成「本就没在跑」而幂等早退，隧道却还在。
     */
    fun rejectPendingStart(error: String) {
        val invoke = synchronized(this) {
            val pending = pendingStart
            if (pending != null) {
                request?.nativeTicket?.let(AndroidNativeMain::cancelBeforeBirth)
                pendingStart = null
                starting = false
            }
            pending
        }
        if (invoke == null) {
            Log.i(TAG, "服务已在运行/起停中，忽略一次无人等待的起核意图（$error）")
            return
        }
        invoke.reject(error, PolarisVpnPlugin.ERR_STARTUP_FAILED)
    }

    /** `BoxService` 起核线程读走本次配置。 */
    @Synchronized
    fun currentConfig(): String? = (request as? MainStartRequest)?.configContent

    /** Called only after durable bytes and digest commit under the original Service owner. */
    @Synchronized
    fun publishRuntimeConfig(attempt: MainKernelAttempt<*>, config: String, digest: String) {
        check(running && !starting && !stopping && !attempt.revoked && MainKernelAttemptRegistry.isCurrent(attempt)) {
            "runtime bridge owner expired"
        }
        val current = request as? MainStartRequest
        if (current == null) {
            check(systemAttempt === attempt) { "runtime bridge request missing" }
            return // System-start reload reads the durable SystemStart source.
        }
        check(current.runId == attempt.runId && current.nativeTicket == attempt.nativeTicket) {
            "runtime bridge request changed"
        }
        request = current.copy(configContent = config, configDigest = digest)
    }

    @Synchronized
    fun currentStartRequest(): MainStartRequest? = request as? MainStartRequest

    @Synchronized
    fun isStopping(): Boolean = stopping

    /** 结账起核：`error == null` 即成功。幂等（重复调用只记日志）。 */
    fun finishStart(
        error: String?,
        code: String = PolarisVpnPlugin.ERR_STARTUP_FAILED,
        attempt: MainKernelAttempt<*>? = null,
    ): Boolean {
        val settlement = synchronized(this) {
            if (systemAttempt != null && systemAttempt !== attempt) return false
            val pending = pendingStart
            val currentRequest = request as? MainStartRequest
            if (attempt != null && systemAttempt == null &&
                (currentRequest?.runId != attempt.runId || currentRequest.nativeTicket != attempt.nativeTicket)) return false
            val receiptError = if (error == null && pending != null &&
                (attempt == null || currentRequest == null || attempt.runId != currentRequest.runId)) {
                "android: 起核回执与当前主核身份不一致"
            } else null
            val failed = error ?: receiptError
            pendingStart = null
            starting = false
            running = failed == null
            if (failed != null) currentRequest?.nativeTicket?.let(AndroidNativeMain::cancelBeforeBirth)
            if (failed != null && attempt == null) request = null
            StartSettlement(pending, currentRequest, failed, systemAttempt != null)
        }
        val (invoke, startRequest, failure, wasSystemStarted) = settlement
        if (invoke == null) {
            if (wasSystemStarted && attempt != null) publishSystemStatusChange(attempt)
            if (!wasSystemStarted) Log.i(TAG, "起核结账时没有待决的 Invoke（error=$failure）")
            return failure == null
        }
        if (failure == null) {
            val delivered = runCatching {
                check(attempt != null && startRequest != null)
                val response = JSObject()
                    .put("runId", attempt.runId)
                    .put("birthNonce", attempt.birthNonce)
                    .put("configDigest", startRequest.configDigest)
                startRequest.claim?.let { response.put("claim", it) }
                attempt.currentTunScope()?.let { scope ->
                    response.put("tun", JSObject()
                        .put("autoRoute", scope.autoRoute)
                        .put("routes", JSONArray(scope.routes))
                        .put("excludedRoutes", JSONArray(scope.excludedRoutes))
                        .put("skippedExcludes", JSONArray(scope.skippedExcludes))
                        .put("allowedPackages", JSONArray(scope.allowedPackages))
                        .put("excludedPackages", JSONArray(scope.excludedPackages))
                        .put("skippedPackages", JSONArray(scope.skippedPackages)))
                }
                invoke.resolve(response)
            }
            if (delivered.isFailure) {
                synchronized(this) { if (request === startRequest) running = false }
                Log.e(TAG, "主核回执投递失败，关闭该 attempt", delivered.exceptionOrNull())
            }
            return delivered.isSuccess
        } else {
            runCatching { invoke.reject(failure, code) }
                .onFailure { Log.e(TAG, "主核失败回执投递失败，继续关闭该 attempt", it) }
            return false
        }
    }

    /** Availability only. Queue delivery outside native/bridge locks. Run + birth
     * are taken from the exact native attempt, never from an unbound global stop. */
    fun publishLifecycle(attempt: MainKernelAttempt<*>, state: String) {
        val deliver = synchronized(this) { lifecycleDeliveryLocked(attempt, state) }
        deliver?.invoke()
    }

    fun publishSystemStatusChange(attempt: MainKernelAttempt<*>) {
        val deliver = synchronized(this) { systemStatusDeliveryLocked(attempt) }
        deliver?.invoke()
    }

    private fun systemStatusDeliveryLocked(attempt: MainKernelAttempt<*>?): (() -> Unit)? {
        if (attempt == null || systemAttempt !== attempt) return null
        val channel = systemStatusEvents ?: return null
        return {
            Handler(Looper.getMainLooper()).post {
                runCatching { channel.sendObject("systemStartChanged") }
                    .onFailure { Log.e(TAG, "系统主核状态通知投递失败", it) }
            }
            Unit
        }
    }

    private fun lifecycleDeliveryLocked(attempt: MainKernelAttempt<*>?, state: String): (() -> Unit)? {
        check(state == "unavailable" || state == "closed")
        if (attempt == null) return null
        val channel = if (systemAttempt === attempt) systemStatusEvents else {
            val current = request as? MainStartRequest ?: return null
            if (current.runId != attempt.runId || current.nativeTicket != attempt.nativeTicket) return null
            current.lifecycleEvents
        } ?: return null
        val event = JSObject().put("runId", attempt.runId)
            .put("birthNonce", attempt.birthNonce).put("state", state)
        return {
            Handler(Looper.getMainLooper()).post {
                runCatching { channel.send(event) }
                    .onFailure { Log.e(TAG, "主核状态事件投递失败", it) }
            }
            Unit
        }
    }

    enum class StopAdmission { Started, AlreadyStopped, Busy }

    /** A second request must not replace the first pending Stop acknowledgement. */
    @Synchronized
    fun beginStop(invoke: Invoke): StopAdmission {
        if (stopping) return StopAdmission.Busy
        (request as? MainStartReservation)?.let {
            // Rust can still be writing resources. Keep this exact reservation
            // until its producer exits, but forbid consuming it to start a service.
            request = it.copy(revoked = true)
            return StopAdmission.AlreadyStopped
        }
        // A failed native attempt keeps its request until its close settles in
        // takeFinishStop. Wait for that close instead of acknowledging early.
        if (!running && !starting && request == null) return StopAdmission.AlreadyStopped
        stopping = true
        pendingStop = invoke
        return StopAdmission.Started
    }

    /** Take all bridge callbacks under B, then deliver them outside B and registry R. */
    fun takeFinishStop(error: String? = null, attempt: MainKernelAttempt<*>? = null): () -> Unit = synchronized(this) {
        val current = request as? MainStartRequest
        val owns = if (systemAttempt != null) {
            systemAttempt === attempt
        } else {
            current != null && attempt != null &&
                current.runId == attempt.runId && current.nativeTicket == attempt.nativeTicket
        }
        if (!owns) return@synchronized {}
        val terminal = listOfNotNull(
            lifecycleDeliveryLocked(attempt, if (error == null) "closed" else "unavailable"),
            systemStatusDeliveryLocked(attempt),
        )
        val stopInvoke = pendingStop
        pendingStop = null
        stopping = false
        val startInvoke = pendingStart
        if (startInvoke != null) request?.nativeTicket?.let(AndroidNativeMain::cancelBeforeBirth)
        pendingStart = null
        starting = false
        if (error != null) {
            // The core is not usable, but its ownership remains reserved until a later confirmed close.
            running = false
            stopping = true
            return@synchronized {
                terminal.forEach { it() }
                runCatching { startInvoke?.reject(error, PolarisVpnPlugin.ERR_STARTUP_FAILED) }
                    .onFailure { Log.e(TAG, "起核失败回执投递失败", it) }
                runCatching { stopInvoke?.reject(error, "ANDROID_CORE_STOP_FAILED") }
                    .onFailure { Log.e(TAG, "停核失败回执投递失败", it) }
            }
        }
        running = false
        systemAttempt = null
        request = null
        // 服务在起核途中被停掉：起核那条 Invoke 也要有回执，否则 Rust 侧只能等超时。
        return@synchronized {
            terminal.forEach { it() }
            runCatching { startInvoke?.reject("Android 隧道在起核途中被停止", PolarisVpnPlugin.ERR_STARTUP_FAILED) }
                .onFailure { Log.e(TAG, "起核停机回执投递失败", it) }
            runCatching { stopInvoke?.resolve() }
                .onFailure { Log.e(TAG, "停核回执投递失败", it) }
        }
    }

    /** 服务无论因何停下都结账；调用者不可持 registry R。 */
    fun finishStop(error: String? = null, attempt: MainKernelAttempt<*>? = null) { takeFinishStop(error, attempt).invoke() }
}
