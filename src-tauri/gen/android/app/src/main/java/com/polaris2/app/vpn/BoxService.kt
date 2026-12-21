// 移植自 sing-box-for-android，文件：app/src/main/java/io/nekohasekai/sfa/bg/BoxService.kt
// Copyright (C) 2022 by nekohasekai <contact-sagernet@sekai.icu>
// 该项目按 GNU General Public License v3（或更新版本）分发，本文件因此继承 GPLv3。
// 与上游的差异：
//   - 不引 kotlinx-coroutines（上游用 GlobalScope + Dispatchers.IO），改用一条命名线程；
//   - 去掉 profile 数据库 / per-app 代理 / OOM 与 power 报告 / 系统代理开关 —— 那些各自依赖上游
//     的 Settings 与 UI，本批射程只到「内核能起、tun 能建」；
//   - 配置来源是 Rust 侧 config-engine 的产物，经 PolarisVpnPlugin 的 start 命令进 VpnBridge；
//     系统发起的起核（无桥调用）改读 Rust 落盘的同一份文件（SystemStart）。

package com.polaris2.app.vpn

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import com.polaris2.app.MainActivity
import com.polaris2.app.BuildConfig
import com.polaris2.app.R
import io.nekohasekai.libbox.CommandServer
import io.nekohasekai.libbox.CommandServerHandler
import io.nekohasekai.libbox.Libbox
import io.nekohasekai.libbox.Notification
import io.nekohasekai.libbox.OverrideOptions
import io.nekohasekai.libbox.RuntimePersistenceHandler
import io.nekohasekai.libbox.PlatformInterface
import io.nekohasekai.libbox.SystemProxyStatus
import io.nekohasekai.libbox.TunOptions
import java.util.concurrent.TimeUnit

/** Keep native error details out of logcat while retaining the failing close component. */
internal fun safeCloseFailureComponent(failure: Throwable): String {
    val message = failure.message.orEmpty()
    val components = listOf(
        "service", "inbound", "certificate-provider", "endpoint", "outbound", "router",
        "connection", "dns-router", "dns-transport", "network", "http-client", "logger",
    ).filter { message.contains("close $it", ignoreCase = true) }
    return components.joinToString("+").ifEmpty { "unknown" }
}

/**
 * 内核生命周期：把 Android 的 Service 回调翻译成 libbox 的 CommandServer 生命周期。
 *
 * 为什么不做成 Service 的基类：载体必须是 `VpnService` 的子类（tun 只能由它建），而将来可能出现
 * 的纯代理载体是普通 `Service`。把生命周期做成被持有的对象，两种载体只需各自转发几个回调。
 * 上游同构（`VPNService` / `ProxyService` 都 `private val service = BoxService(this, this)`）。
 */
class BoxService(
    private val service: Service,
    private val platformInterface: PlatformInterface,
) : CommandServerHandler {
    /** Legacy selected AAR still uses the same original-attempt descriptor custody. */
    internal fun installTun(attempt: MainKernelAttempt<CommandServer>, settings: AndroidTunSettings, descriptor: ParcelFileDescriptor): Int {
        val bridge = nativeTunBridge
        if (bridge == null || bridge.attempt !== attempt) {
            descriptor.close()
            error("android: TUN descriptor has no exact attempt owner")
        }
        return bridge.installLegacy(settings, descriptor)
    }

    private fun bindNativeTun(attempt: MainKernelAttempt<CommandServer>, opener: PolarisVpnService): AndroidNativeTunBridge {
        val bridge = AndroidNativeTunBridge(attempt, { opener.captureTunSettings(it) }, ::readRuntimeAdmission,
            current = {
                check(mainAttempt === attempt && !attempt.revoked &&
                    (state == ServiceState.Starting || state == ServiceState.Started) &&
                    MainKernelAttemptRegistry.isCurrent(attempt)) { "android: native TUN attempt revoked" }
            },
            stillOwner = {
                check(mainAttempt === attempt && MainKernelAttemptRegistry.isCurrent(attempt)) {
                    "android: native TUN exact close owner differs"
                }
            },
            onUnknown = {
                AndroidNativeMain.unknown(attempt)
                mainHandler.post { stopService(attempt) }
            },
        )
        synchronized(this) {
            check(mainAttempt === attempt && !attempt.revoked && nativeTunBridge == null)
            MainKernelAttemptRegistry.bindTunOwner(attempt, bridge, bridge::currentScope)
            nativeTunBridge = bridge
        }
        return bridge
    }

    @Volatile
    var state: ServiceState = ServiceState.Stopped
        private set(value) {
            field = value
            QuickControls.onServiceState(value)
        }

    private val mainHandler = Handler(Looper.getMainLooper())
    private val notification = ServiceNotification(service)
    @Volatile private var commandServer: CommandServer? = null
    @Volatile private var mainAttempt: MainKernelAttempt<CommandServer>? = null
    @Volatile private var nativeTunBridge: AndroidNativeTunBridge? = null
    private var receiverRegistered = false
    private var runtimePersistenceEpoch = 0L

    private val stopReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (intent.action != ServiceAction.SERVICE_STOP) return
            // 这条广播只来自通知栏、App、磁贴和小组件的「断开」，
            // 都是「用户要它断开」。撤销准入，否则系统下次拉起服务会违背用户意图把它连回去。
            SystemStart.forget(context, "用户断开")
            stopService(userRequested = true)
        }
    }

    fun onStartCommand(startId: Int): Int {
        val (attempt, stopUnowned) = synchronized(this) {
            if (state != ServiceState.Stopped || mainAttempt != null) Pair(null, false)
            else {
                val generation = SystemStart.generation()
                val systemRunId = java.util.UUID.randomUUID().toString()
                val request = VpnBridge.currentStartRequest()
                val nativeTicket = if (request != null) request.nativeTicket else try {
                    AndroidNativeMain.reserveSystem(systemRunId)
                } catch (_: AndroidNativeAdmission.AdmissionClosed) {
                    return@synchronized Pair(null, true)
                } catch (_: IllegalStateException) {
                    return@synchronized Pair(null, true)
                }
                // The bridge may replace the request between the snapshot and the gate.
                val admission = LegacySystemStartFence.admitCurrentRequest(request, VpnBridge::currentStartRequest) {
                    // Resource ownership precedes registry visibility and queued native work.
                    val network = DefaultNetworkMonitor.createSession()
                    val dns = MainAttemptDns.create { network.defaultNetwork }
                    var claimed = false
                    try {
                        val next = MainKernelAttempt<CommandServer>(
                            generation,
                            request?.runId ?: systemRunId,
                            nativeTicket,
                            dns,
                            network,
                        )
                        if (!MainKernelAttemptRegistry.isVacant() ||
                            (request == null && !VpnBridge.beginSystemStart(next))) null
                        else {
                            check(MainKernelAttemptRegistry.claim(next) { stopService(next) }) {
                                "主核准入锁内 registry 归属发生变化"
                            }
                            claimed = true
                            mainAttempt = next
                            state = ServiceState.Starting
                            next
                        }
                    } finally {
                        // No getter/native worker saw a rejected resource. Do not touch the singleton.
                        if (!claimed) runCatching { network.beginClose(); dns.closeUnused() }
                            .onFailure { Log.e(TAG, "主核未发布 DNS 资源清理未知") }
                    }
                }
                if (admission.value == null && request == null) {
                    AndroidNativeMain.cancelBeforeBirth(nativeTicket)
                }
                Pair(admission.value, synchronized(MainKernelAttemptRegistry) {
                    admission.value == null && shouldStopUnownedServiceStart(state, mainAttempt != null)
                })
            }
        }
        if (attempt == null) {
            if (stopUnowned) {
                // startForegroundService already committed the 5s FGS deadline.
                // This instance owns no attempt, so stop it before that deadline.
                Log.i(TAG, "起核意图已失效，停止无主前台服务")
                QuickControls.onStartFailed()
                // Android compares startId atomically. A newer intent/owner may
                // have arrived since the short decision locks were released.
                service.stopSelfResult(startId)
                return Service.START_NOT_STICKY
            }
            // An existing attempt owns its bridge reply. A duplicate system intent
            // cannot reject that pending Start or clear its config.
            Log.i(TAG, "忽略重复起核意图，服务处于 $state 状态")
            return Service.START_NOT_STICKY
        }
        VpnBridge.publishSystemStatusChange(attempt)
        // 先立前台通知：startForeground 的 5 秒窗口从 onStartCommand 起算，而内核起来要秒级。
        try {
            synchronized(this) {
                // Stop may win after admission but before foreground publication. Do not
                // let that revoked start open an epoch newer than its queued close.
                if (!isStarting(attempt) || !MainKernelAttemptRegistry.isCurrent(attempt)) {
                    attempt.skipPreparation()
                    service.stopSelfResult(startId)
                    return Service.START_NOT_STICKY
                }
                notification.show(ServiceState.Starting, PROFILE_NAME)
                registerStopReceiver()
            }
            // A Stop broadcast sent before receiver registration has no target.
            // Recheck the bridge after registration and take over that pending Stop.
            if (VpnBridge.isStopping() || !isStarting(attempt)) {
                attempt.skipPreparation()
                // An exact barrier close may have run before registration. Its
                // first Stop could not unregister a receiver that did not exist.
                unregisterStopReceiver()
                stopService(attempt)
                return Service.START_NOT_STICKY
            }
            Thread({ startKernel(attempt) }, "polaris-box-start").start()
        } catch (error: Throwable) {
            attempt.skipPreparation()
            synchronized(this) {
                if (mainAttempt === attempt) VpnBridge.finishStart(error.message ?: "Android 起核线程创建失败", attempt = attempt)
            }
            stopService(attempt)
        }
        return Service.START_NOT_STICKY
    }

    fun onBind() = null

    fun onDestroy() {
        stopService()
    }

    fun onRevoke() {
        // 用户在系统设置里撤销了 VPN 授权，或另一个 VPN 应用抢走了隧道。两者都意味着「不该再自启」。
        SystemStart.forget(service, "VPN 授权被撤销")
        stopService()
    }

    private fun isStarting(attempt: MainKernelAttempt<CommandServer>): Boolean = synchronized(this) {
        mainAttempt === attempt && !attempt.revoked && state == ServiceState.Starting
    }

    private fun startKernel(attempt: MainKernelAttempt<CommandServer>) {
        // 桥交来的那一份（经桥起核）；`null` = 系统发起的起核，配置读 Rust 落盘的同一份文件。
        val bridgeConfig = VpnBridge.currentConfig()
        try {
            check(isStarting(attempt)) { "旧起核尝试已撤销" }
            val config = bridgeConfig ?: SystemStart.load(service)
            val bridgeDigest = if (bridgeConfig != null) {
                val request = VpnBridge.currentStartRequest()
                check(request != null && request.runId == attempt.runId &&
                    SystemStart.sha256(config.toByteArray(Charsets.UTF_8)) == request.configDigest) {
                    "android: 起核配置摘要或 runId 与主核 attempt 不一致"
                }
                request.configDigest
            } else null
            // This slice has no managed Start admission yet. A marker blocks every legacy bridge start.
            if (bridgeConfig != null) SystemStart.requireLegacyAllowed(service)
            SystemEndpointGuard.requireSupported(config)
            val nativeTicket = checkNotNull(attempt.nativeTicket) { "android: 主核原生准入票缺失" }
            attempt.bindTailscaleStore(AndroidNativeAdmissionGate.ledger)
            AndroidNativeMain.enterBirth(nativeTicket)
            PolarisApplication.ensureSetup()
            // Reserve before native birth. A failed/cancelled birth can still leave a
            // tonic connector carrying requests for this exact endpoint.
            attempt.dualModeApiPort = MainDualModeEndpointTombstone.claimBirth(config)
            TransientSpeedtestHost.withMainStart(attempt, { isStarting(attempt) }) {
                AndroidNativeMain.construct(attempt) {
                    TransientLoginHost.withMainConfig(attempt, config, { isStarting(attempt) }) {
                        check(isStarting(attempt)) { "起核已被停核接管" }
                        checkNotNull(attempt.network).start()
                        check(isStarting(attempt)) { "起核已被停核接管" }
                        val tunOpener = platformInterface as? PolarisVpnService
                            ?: error("android: 主核没有绑定 attempt 的 TUN 载体")
                        val dnsPlatform = checkNotNull(attempt.dns).bindPlatform(platformInterface)
                        val wifi = AssociatedWifi { startObservation ->
                            synchronized(attempt.operationLock) refreshScene@ {
                                if (attempt.revoked || mainAttempt !== attempt) return@refreshScene false
                                if (state != ServiceState.Started) return@refreshScene true
                                val server = commandServer ?: return@refreshScene false
                                if (!server.needWIFIState()) return@refreshScene false
                                startObservation()
                                server.updateWIFIState()
                                true
                            }
                        }
                        attempt.associatedWifi = wifi
                        val boundPlatform = object : PlatformInterface by dnsPlatform {
                            override fun openTun(options: TunOptions): Int = tunOpener.openTun(attempt, options)
                            override fun readWIFIState() = if (attempt.revoked) null else wifi.read()
                            override fun startDefaultInterfaceMonitor(listener: io.nekohasekai.libbox.InterfaceUpdateListener) =
                                checkNotNull(attempt.network).startListener(listener)
                            override fun closeDefaultInterfaceMonitor(listener: io.nekohasekai.libbox.InterfaceUpdateListener) =
                                checkNotNull(attempt.network).closeListener(listener)
                        }
                        val nativeTun = bindNativeTun(attempt, tunOpener)
                        val server = Libbox.newStrictCommandServer(AttemptHandler(attempt, this), boundPlatform)
                        attempt.publish(server)
                        synchronized(this) { if (mainAttempt === attempt) commandServer = server }
                        // Optional setter is discovered from the real selected binding, before platform Initialize.
                        nativeTun.register(server)
                        AndroidRuntimeTailscaleBridge.register(server, attempt, service.dataDir) {
                            mainAttempt === attempt && commandServer === server && state == ServiceState.Started
                        }
                        check(isStarting(attempt)) { "起核已被停核接管" }
                        server.start()
                        // No login instance may hold this Tailscale state directory during main startup.
                        check(isStarting(attempt)) { "起核已被停核接管" }
                        SystemStart.requireLegacyAllowed(service)
                        observeNativeInput(attempt, server, config, { isStarting(attempt) }) {
                            AndroidRuntimeTailscaleBridge.startMain(server, config, OverrideOptions(),
                                runtimePersistenceHandler(attempt, server))
                        }
                        admitRuntimeProtocol(attempt, server) { isStarting(attempt) }
                        SystemStart.requireLegacyAllowed(service)
                    }
                }
            }
            val acknowledged = synchronized(this) {
                // stopService 持同一把锁：停核已接管时不可重新放开命令流。
                check(mainAttempt === attempt && !attempt.revoked && state == ServiceState.Starting) { "起核已被停核接管" }
                check(attempt.runtimeAdmission != null) { "runtime protocol was not admitted" }
                fun acknowledge(): Boolean {
                    attempt.acknowledgeStart()
                    if (bridgeConfig != null) NativeReconnectNotice.clear(service)
                    state = ServiceState.Started
                    try {
                        StatsBridge.activateAll()
                        val accepted = VpnBridge.finishStart(null, attempt = attempt)
                        if (!accepted) state = ServiceState.Starting
                        return accepted
                    } catch (failure: Throwable) {
                        state = ServiceState.Starting
                        throw failure
                    }
                }
                val accepted = if (bridgeDigest != null) {
                    SystemStart.persistRuntime(service, config, bridgeDigest, attempt.systemStartGeneration,
                        allowed = { isStarting(attempt) && !VpnBridge.isStopping() && MainKernelAttemptRegistry.isCurrent(attempt) },
                        publish = ::acknowledge)
                } else acknowledge()
                if (BuildConfig.DEBUG) {
                    val _ = runCatching {
                        commandServer?.let { DebugAppliedInputs.witness.acknowledge(attempt, it, accepted) }
                    }
                }
                accepted
            }
            if (!acknowledged) {
                // The native service may already be running. Keep its registry owner
                // until this exact attempt's close completes; never publish it as ready.
                stopService(attempt)
                return
            }
            attempt.associatedWifi?.refresh()
            mainHandler.post {
                synchronized(this) {
                    if (mainAttempt === attempt && MainKernelAttemptRegistry.isCurrent(attempt) &&
                        !attempt.revoked && state == ServiceState.Started) {
                        commandServer?.let(notification::onStarted)
                    }
                }
            }
            Log.i(TAG, "内核已启动")
        } catch (e: Throwable) {
            if (BuildConfig.DEBUG) {
                val _ = runCatching { DebugAppliedInputs.witness.seal(attempt) }
            }
            attempt.skipPreparation()
            // 🔴 这条 catch 此前只 Log.e + stopService()，Rust 侧什么都收不到 —— 那正是
            // 「静默没起来」的现场。先结账（把内核原话带回去），再拆自己。
            Log.e(TAG, "内核启动失败", e)
            // Failed candidates leave the last admitted configuration in place.
            // persistRuntime invalidates the digest itself if its commit fails partway.
            val current = synchronized(this) {
                if (mainAttempt !== attempt || attempt.revoked || state != ServiceState.Starting) false
                else {
                    VpnBridge.finishStart(
                        e.message ?: e.toString(),
                        when (e) {
                            is SystemEndpointGuard.Unsupported -> SystemEndpointGuard.ERROR
                            is AndroidNativeAdmission.CapacityClosed -> AndroidNativeAdmission.CAPACITY_CODE
                            is AndroidNativeAdmission.AdmissionClosed -> PolarisVpnPlugin.ERR_NATIVE_ADMISSION_CLOSED
                            else -> PolarisVpnPlugin.ERR_STARTUP_FAILED
                        },
                        attempt = attempt,
                    )
                    true
                }
            }
            if (current && bridgeConfig == null) QuickControls.onStartFailed()
            if (current && bridgeConfig == null && e is DualModeEndpointTombstone.Retired) {
                runCatching { showReconnectNotice(attempt) }
                    .onFailure { Log.e(TAG, "重连提醒失败，仍需关闭拒收的旧端点", it) }
            }
            if (current) stopService(attempt)
        }
    }

    // ── CommandServerHandler ────────────────────────────────────────────────────

    private inner class AttemptHandler(
        private val attempt: MainKernelAttempt<CommandServer>,
        delegate: CommandServerHandler,
    ) : CommandServerHandler by delegate {
        override fun serviceStop() {
            stopService(attempt)
        }

        override fun serviceReload() {
            this@BoxService.serviceReload(attempt)
        }
    }

    override fun serviceStop() {
        AndroidNativeMain.controls.rejectUnbound(AndroidNativeAdmission.Kind.TargetlessStop) {
            Log.w(TAG, "无来源的主核 Stop 回调准入被拒 type=${it.javaClass.simpleName}")
        }
    }

    override fun serviceReload() {
        AndroidNativeMain.controls.rejectUnbound(AndroidNativeAdmission.Kind.TargetlessReload) {
            Log.w(TAG, "无来源的主核 Reload 回调准入被拒 type=${it.javaClass.simpleName}")
        }
    }

    private fun serviceReload(expectedAttempt: MainKernelAttempt<CommandServer>) {
        val attempt = expectedAttempt
        AndroidNativeMain.controls.reload(
            attempt,
            target = { synchronized(this) {
                if (mainAttempt === attempt && !attempt.revoked && state == ServiceState.Started &&
                    MainKernelAttemptRegistry.isCurrent(attempt)) commandServer else null
            } },
            allowed = { server -> isReloadCurrent(attempt, server) },
            // 系统发起的核没有桥配置 ⇒ 与起核同源，读 Rust 落盘的那一份。
            loadConfig = { VpnBridge.currentConfig() ?: SystemStart.load(service) },
            preflight = { config ->
                SystemEndpointGuard.requireSupported(config)
                MainDualModeEndpointTombstone.requireReloadAllowed(attempt.dualModeApiPort != null, config)
            },
            withHosts = { server, config, nativeReload ->
                TransientSpeedtestHost.withMainStart(attempt, { isReloadCurrent(attempt, server) }) {
                    TransientLoginHost.withMainReload(attempt, config,
                        allowed = { isReloadCurrent(attempt, server) },
                        joinsOriginal = { AndroidRuntimeTailscaleBridge.joinsOriginalOnReload(attempt, server, it) }) {
                        SystemStart.requireLegacyAllowed(service)
                        nativeReload()
                    }
                    // Directory custody publishes the new startup cohort before the live Core is admitted.
                    try {
                        AndroidRuntimeTailscaleBridge.requireReloadRetirement(attempt)
                        admitRuntimeProtocol(attempt, server) { isReloadCurrent(attempt, server) }
                    } catch (failure: Throwable) {
                        // The replacement returned but cannot be published as a paired live core.
                        // Exact-attempt Stop queues Close behind this same operationLock.
                        stopService(attempt)
                        throw failure
                    }
                    SystemStart.requireLegacyAllowed(service)
                }
            },
            nativeReload = { server, config ->
                // construct enters admission before OverrideOptions' first JNI allocation.
                // CAS the preflight/host snapshot and revoke the previous callback epoch
                // together. A HOT receipt committed since loadConfig must never be lost.
                val persistence = runtimePersistenceHandler(attempt, server, expectedReloadConfig = config)
                observeNativeInput(attempt, server, config, { isReloadCurrent(attempt, server) }) {
                    AndroidRuntimeTailscaleBridge.startMain(server, config, OverrideOptions(), persistence)
                }
            },
            setError = { server, error -> setReloadError(server, error) },
            reconnectNotice = {
                Log.w(TAG, "双态内核重载被拒；保持现有连接，请通过应用重新连接")
                showReconnectNotice(attempt)
            },
            logFailure = { Log.e(TAG, "重载失败 type=${it.javaClass.simpleName}") },
        )
    }

    /** Native starts (including OS always-on) cannot bypass protocol admission in Rust. */
    private fun admitRuntimeProtocol(
        attempt: MainKernelAttempt<CommandServer>, server: CommandServer, current: () -> Boolean,
    ) {
        check(Thread.holdsLock(attempt.operationLock)) { "runtime admission requires the native operation owner" }
        val epoch = synchronized(this) {
            check(current() && mainAttempt === attempt && commandServer === server &&
                !attempt.revoked && MainKernelAttemptRegistry.isCurrent(attempt)) { "runtime admission owner expired" }
            runtimePersistenceEpoch
        }
        // Real generated Java bridge; a missing method/query error is a startup failure.
        // JNI stays outside BoxService's short monitor so persistence/Stop cannot deadlock.
        val admission = readRuntimeAdmission(server)
        synchronized(this) {
            check(current() && mainAttempt === attempt && commandServer === server &&
                runtimePersistenceEpoch == epoch && !attempt.revoked &&
                MainKernelAttemptRegistry.isCurrent(attempt)) { "runtime admission receipt was superseded" }
            attempt.runtimeAdmission = admission
        }
    }

    private fun readRuntimeAdmission(server: CommandServer): RuntimeProtocolAdmission {
        val is64Bit = android.os.Process.is64Bit()
        val processAbis = if (is64Bit) Build.SUPPORTED_64_BIT_ABIS else Build.SUPPORTED_32_BIT_ABIS
        val platform = RuntimeProtocolAdmission.androidPlatform(BuildConfig.FLAVOR, is64Bit, processAbis.toList())
        return RuntimeProtocolAdmission.decode(server.runtimeCapabilities(), platform)
    }

    /** New native incarnation gets a fresh epoch; never hold this lock across Go. */
    private fun runtimePersistenceHandler(
        attempt: MainKernelAttempt<CommandServer>, server: CommandServer, expectedReloadConfig: String? = null,
    ): RuntimePersistenceHandler {
        val epoch = synchronized(this) {
            check(mainAttempt === attempt && commandServer === server && !attempt.revoked &&
                MainKernelAttemptRegistry.isCurrent(attempt)) { "runtime persistence owner expired" }
            if (expectedReloadConfig != null) {
                check(state == ServiceState.Started) { "runtime reload owner expired" }
                val currentConfig = VpnBridge.currentConfig() ?: SystemStart.load(service)
                check(currentConfig == expectedReloadConfig) { "runtime reload source superseded by committed configuration" }
            }
            attempt.runtimeAdmission = null
            ++runtimePersistenceEpoch
        }
        return object : RuntimePersistenceHandler {
            override fun runtimePersistenceMode(): String = "exact_configuration_file"
            private var incarnation: String? = null
            private var lastRevision = -1L
            private var lastDigest: String? = null
            override fun persistRuntimeConfiguration(runtimeIncarnation: String, revision: Long,
                                                     effectiveDigest: String, configContent: String) {
                // Do not acquire operationLock or call Go: Close can be joining this callback.
                try {
                    synchronized(this@BoxService) {
                        fun current() = mainAttempt === attempt && commandServer === server &&
                            runtimePersistenceEpoch == epoch && !attempt.revoked && state == ServiceState.Started &&
                            MainKernelAttemptRegistry.isCurrent(attempt)
                        check(current()) { "runtime persistence owner expired" }
                        check(runtimeIncarnation.isNotEmpty() && revision >= 0 &&
                            attempt.runtimeAdmission?.identity?.incarnation == runtimeIncarnation &&
                            (incarnation == null || incarnation == runtimeIncarnation) &&
                            revision >= lastRevision && (revision != lastRevision || lastDigest == effectiveDigest)) {
                            "runtime persistence receipt is stale"
                        }
                        // Advance the receipt fence even if storage fails; an older retry cannot overwrite it.
                        incarnation = runtimeIncarnation
                        lastRevision = revision
                        lastDigest = effectiveDigest
                        SystemStart.persistRuntime(service, configContent, effectiveDigest, attempt.systemStartGeneration,
                            ::current) {
                            VpnBridge.publishRuntimeConfig(attempt, configContent, effectiveDigest)
                            true
                        }
                    }
                } finally {
                    // Core can publish the new graph before persistence completes.
                    attempt.associatedWifi?.refresh()
                }
            }
        }
    }

    /** Same operationLock as JNI. Digest/current lookups are outside the short observer gate. */
    private fun observeNativeInput(
        attempt: MainKernelAttempt<CommandServer>, server: CommandServer, config: String,
        current: () -> Boolean, nativeCall: () -> String?,
    ) {
        val token = if (BuildConfig.DEBUG) runCatching {
            check(Thread.holdsLock(attempt.operationLock))
            val digest = SystemStart.sha256(config.toByteArray(Charsets.UTF_8))
            DebugAppliedInputs.witness.begin(attempt, server, attempt.runId, attempt.birthNonce, digest)
        }.getOrNull() else null
        if (BuildConfig.DEBUG && token == null) {
            val _ = runCatching { DebugAppliedInputs.witness.seal(attempt) }
        }
        try {
            checkNotNull(attempt.tailscaleStore).invoke(config, { AndroidTailscaleStoreCustody.export(server) },
                startupReceipt = { it }, action = nativeCall)
            if (token != null) {
                val _ = runCatching {
                    DebugAppliedInputs.witness.returned(token, current() && !attempt.revoked && MainKernelAttemptRegistry.isCurrent(attempt))
                }
            }
        } catch (failure: Throwable) {
            if (token != null) {
                val _ = runCatching { DebugAppliedInputs.witness.failed(token) }
            }
            throw failure
        }
    }

    private fun isReloadCurrent(attempt: MainKernelAttempt<CommandServer>, server: CommandServer): Boolean =
        synchronized(this) {
            mainAttempt === attempt && !attempt.revoked && state == ServiceState.Started && commandServer === server &&
                MainKernelAttemptRegistry.isCurrent(attempt)
        }

    /** Only the same entered control boundary may call this; it checks exact ownership under operationLock. */
    private fun setReloadError(server: CommandServer, error: Throwable) {
        server.setError("android: reload: ${error.message}")
    }

    private fun showReconnectNotice(attempt: MainKernelAttempt<CommandServer>) {
        synchronized(this) {
            if (mainAttempt !== attempt || attempt.revoked ||
                (state != ServiceState.Starting && state != ServiceState.Started)) return
            NativeReconnectNotice.require(service, attempt.birthNonce)
        }
        val channel = "polaris-endpoint-reconnect"
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            PolarisApplication.notification.createNotificationChannel(
                NotificationChannel(channel, service.getString(R.string.notification_reconnect_channel), NotificationManager.IMPORTANCE_DEFAULT),
            )
        }
        val notice = NotificationCompat.Builder(service, channel)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setContentTitle(service.getString(R.string.notification_reconnect_title))
            .setContentText(service.getString(R.string.notification_reconnect_body))
            .setAutoCancel(true)
            .setContentIntent(PendingIntent.getActivity(
                service, 0,
                Intent(service, MainActivity::class.java).setFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            ))
            .build()
        NativeReconnectNotice.notifyIfOwner(service, attempt.birthNonce, notice)
    }

    // Android 没有「系统 HTTP 代理开关」这一层：VpnService.Builder.setHttpProxy 是随隧道一起
    // 生效的，不是可独立开关的状态。故恒报不可用，而不是假装可切。
    override fun getSystemProxyStatus(): SystemProxyStatus = SystemProxyStatus().apply {
        available = false
        enabled = false
    }

    override fun setSystemProxyEnabled(isEnabled: Boolean) {
    }

    override fun triggerNativeCrash() {
        Thread {
            Thread.sleep(200)
            throw RuntimeException("debug native crash")
        }.start()
    }

    override fun writeDebugMessage(message: String?) {
        Log.d(TAG, message ?: return)
    }

    // SSH agent 转发要一个能连到宿主 agent 的 fd，Android 上没有对应物。
    override fun connectSSHAgent(): Int = -1

    // ── 内核发起的通知（证书过期、Taildrop 等）──────────────────────────────────
    // 与前台服务那条常驻通知分开：这些是**事件**，可点掉，且各自有自己的频道。

    fun sendNotification(notification: Notification) {
        // 登录由应用内绑定请求处理。主核每次启动上报的待授权状态只用于界面显示。
        if (notification.identifier == "tailscale-authentication" && notification.typeID == 10) return

        val channel = "polaris-event-${notification.typeID}"
        val builder = NotificationCompat.Builder(service, channel)
            .setShowWhen(false)
            .setContentTitle(notification.title)
            .setContentText(notification.body)
            .setOnlyAlertOnce(true)
            .setAutoCancel(true)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setCategory(NotificationCompat.CATEGORY_EVENT)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
        if (!notification.subtitle.isNullOrBlank()) {
            builder.setSubText(notification.subtitle)
        }
        if (!notification.openURL.isNullOrBlank()) {
            builder.setContentIntent(
                PendingIntent.getActivity(
                    service,
                    0,
                    Intent(service, MainActivity::class.java)
                        .setAction(Intent.ACTION_VIEW)
                        .setData(Uri.parse(notification.openURL))
                        .setFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT),
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                        PendingIntent.FLAG_IMMUTABLE
                    } else {
                        0
                    },
                ),
            )
        }
        val identifier = notification.identifier
        val typeID = notification.typeID
        val typeName = notification.typeName
        mainHandler.post {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                PolarisApplication.notification.createNotificationChannel(
                    NotificationChannel(channel, typeName, NotificationManager.IMPORTANCE_HIGH),
                )
            }
            PolarisApplication.notification.notify(identifier, typeID, builder.build())
        }
    }

    fun cancelNotification(identifier: String, typeID: Int) {
        mainHandler.post { PolarisApplication.notification.cancel(identifier, typeID) }
    }

    // ── 停机 ────────────────────────────────────────────────────────────────────

    @Volatile private var closeFailed = false

    @Synchronized
    private fun stopService(
        expectedAttempt: MainKernelAttempt<CommandServer>? = null,
        userRequested: Boolean = false,
    ) {
        val attempt = mainAttempt
        if (expectedAttempt != null && attempt !== expectedAttempt) return
        if (attempt != null && !MainKernelAttemptRegistry.isCurrent(attempt)) return
        // An explicit Stop can arrive after automatic cleanup started. Mark it
        // before the in-flight-close early return so its exact callback sees it.
        if (userRequested && attempt != null) attempt.clearReconnectNoticeOnClose = true
        if (state == ServiceState.Stopped && attempt == null) {
            if (userRequested) {
                runCatching {
                    MainKernelAttemptRegistry.requestReconnectNoticeDismissal(
                        { NativeReconnectNotice.owner(service) },
                        { NativeReconnectNotice.clearIfOwner(service, it) },
                    )
                }.onFailure { Log.e(TAG, "清理已断开连接的重连提醒失败", it) }
            }
            return
        }
        // A pending close owns this attempt. A second stop cannot start another native
        // close or release its claims while the first job is still running.
        if (state == ServiceState.Stopping && !closeFailed) return
        if (attempt == null) {
            return
        }
        if (attempt.closed.isDone) {
            val failure = attempt.closeFailure()
            if (failure != null) VpnBridge.finishStop("android: 内核关闭失败", attempt)
            return
        }
        val firstStop = state != ServiceState.Stopping
        val wasStarted = state == ServiceState.Started
        closeFailed = false
        state = ServiceState.Stopping
        attempt.runtimeAdmission = null
        VpnBridge.publishLifecycle(attempt, "unavailable")
        if (BuildConfig.DEBUG) {
            val _ = runCatching { DebugAppliedInputs.witness.seal(attempt) }
        }
        val detachedTun = attempt.revokeAndDetachTun()
        VpnBridge.publishSystemStatusChange(attempt)
        StatsBridge.closeAll()
        unregisterStopReceiver()
        if (firstStop) {
            val notificationEpoch = notification.invalidateForStop()
            mainHandler.post {
                synchronized(this) {
                    if (MainKernelAttemptRegistry.isCurrent(attempt) ||
                        (mainAttempt == null && state == ServiceState.Stopped && MainKernelAttemptRegistry.isVacant())) {
                        notification.close(notificationEpoch)
                    }
                }
            }
            attempt.closed.whenComplete { failure, error ->
                onAttemptClosed(attempt, error ?: failure)
            }
            attempt.closeOnce { server ->
                var closeStage = "network-monitor"
                try {
                    attempt.network?.stop()
                    closeStage = "wifi-observation"
                    attempt.associatedWifi?.close()
                    closeStage = "speedtest-ownership"
                    TransientSpeedtestHost.closeMain(attempt) {
                        // Start/Reload holds this exact attempt's operationLock. A
                        // pre-fence call already past the final admission check must
                        // leave native code before terminal Close can release owner.
                        synchronized(attempt.operationLock) {
                            closeStage = "login-ownership"
                            TransientLoginHost.closeMain(attempt) {
                                // Strict close joins native Start/Reload, physical readers and callbacks.
                                // Core retires exact V1 sessions only after its duplicate has closed.
                                closeStage = "native-service"
                                try {
                                    server?.closeService()
                                } finally {
                                    if (wasStarted) QuickControls.persistFinalTraffic(server)
                                }
                                // A failed native join keeps every original FD in the exact attempt's custody.
                                server?.let { original -> attempt.tailscaleStore?.closed { AndroidTailscaleStoreCustody.export(original) } }
                                closeStage = "native-tun-originals"
                                detachedTun?.close()
                                closeStage = "native-command"
                                server?.close()
                            }
                        }
                    }
                } catch (failure: Throwable) {
                    // Native errors may contain a node address or config value. Log only
                    // fixed diagnostic labels; preserve the original failure for ownership.
                    Log.e(TAG, "主核关闭失败 stage=$closeStage component=${safeCloseFailureComponent(failure)} type=${failure.javaClass.simpleName}")
                    throw failure
                }
            }
        }
        Thread({
            try {
                attempt.closed.get(8, TimeUnit.SECONDS)
            } catch (_: java.util.concurrent.TimeoutException) {
                synchronized(this) {
                    if (mainAttempt === attempt && state == ServiceState.Stopping && !attempt.closed.isDone) {
                        closeFailed = true
                        VpnBridge.finishStop("android: 主核 cleanupUnknown，关闭仍在进行", attempt)
                    }
                }
            } catch (_: Exception) {
                // onAttemptClosed reports confirmed native errors.
            }
        }, "polaris-main-close-timeout").start()
    }

    private fun onAttemptClosed(attempt: MainKernelAttempt<CommandServer>, failure: Throwable?) {
        var deliverStop: (() -> Unit)? = null
        synchronized(this) {
            if (mainAttempt !== attempt || !MainKernelAttemptRegistry.isCurrent(attempt)) return
            if (failure != null) {
                AndroidNativeMain.unknown(attempt)
                Log.e(TAG, "主核关闭回执失败 component=${safeCloseFailureComponent(failure)} type=${failure.javaClass.simpleName}")
                closeFailed = true
                VpnBridge.finishStop("android: 内核关闭失败", attempt)
                return
            }
            // The old attempt cannot settle a later bridge: new admission remains
            // forbidden until this exact close result is acknowledged and cleared.
            check(MainKernelAttemptRegistry.completeAfterClose(attempt) {
                deliverStop = VpnBridge.takeFinishStop(attempt = attempt)
                commandServer = null
                nativeTunBridge = null
                mainAttempt = null
                state = ServiceState.Stopped
                closeFailed = false
            }) { "主核关闭回执与进程所有权不一致" }
        }
        AndroidNativeMain.settleAfterExactRelease(attempt)
        // Failed SystemStart cleanup is automatic and must leave its reason
        // visible. Explicit disconnect may clear only this attempt's notice;
        // a successor can already have written a different owner after release.
        if (attempt.clearReconnectNoticeOnClose) {
            runCatching { NativeReconnectNotice.clearIfOwner(service, attempt.birthNonce) }
                .onFailure { Log.e(TAG, "清理重连提醒失败", it) }
        }
        deliverStop?.invoke()
        mainHandler.post {
            synchronized(this) {
                if (mainAttempt == null && state == ServiceState.Stopped && MainKernelAttemptRegistry.isVacant()) {
                    service.stopSelf()
                }
            }
        }
    }

    private fun registerStopReceiver() {
        if (receiverRegistered) return
        ContextCompat.registerReceiver(
            service,
            stopReceiver,
            IntentFilter(ServiceAction.SERVICE_STOP),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        receiverRegistered = true
    }

    private fun unregisterStopReceiver() {
        if (!receiverRegistered) return
        val _ = runCatching { service.unregisterReceiver(stopReceiver) }
        receiverRegistered = false
    }

    companion object {
        private const val TAG = "PolarisBoxService"
        private const val PROFILE_NAME = "Polaris"

        /** 外部（通知按钮、将来的 UI/命令面）请求停机的唯一入口。 */
        fun requestStop(context: Context) {
            context.sendBroadcast(Intent(ServiceAction.SERVICE_STOP).setPackage(context.packageName))
        }
    }
}
