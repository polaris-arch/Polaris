package com.polaris2.app.vpn

import android.os.Handler
import android.os.Looper
import android.util.Log
import java.util.UUID
import java.util.concurrent.TimeUnit

internal const val ANDROID_CORE_START_FAILED = "STARTUP_FAILED"
internal const val ANDROID_CORE_ADMISSION_CLOSED = "ANDROID_NATIVE_ADMISSION_CLOSED"
internal const val ANDROID_CORE_STOP_FAILED = "ANDROID_CORE_STOP_FAILED"

/** One attempt's original acknowledgement, not a command or a second attempt owner. */
internal sealed interface AndroidStartOutcome {
    data class Ready(
        val target: MainKernelExactTarget,
        val configDigest: String,
        val claim: String?,
        val tun: TunScope?,
    ) : AndroidStartOutcome

    data class Rejected(val message: String, val code: String) : AndroidStartOutcome
}

internal fun interface AndroidStartReply {
    fun complete(outcome: AndroidStartOutcome)
}

internal fun interface AndroidStopReply {
    fun complete(error: String?)
}

internal data class AndroidDrainObservation(
    val processNonce: String,
    val status: LegacyAdmissionFence.Status,
)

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
    val lifecycleEvents: AndroidLifecycleSink? = null,
) : MainStartSlot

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
            runCatching { pending.complete(AndroidStartOutcome.Rejected("android: legacy 起核被受管迁移屏障接管", ANDROID_CORE_START_FAILED)) }
                .onFailure { Log.e("PolarisLegacyFence", "旧桥请求回执投递失败", it) }
        }
        begun.ownerToClose?.let { owner ->
            Thread({
                runCatching { owner.requestClose?.invoke() ?: error("exact close unavailable") }
                    .onFailure { Log.e("PolarisLegacyFence", "确切主核关闭失败：${owner.attempt.runId}", it) }
            }, "polaris-legacy-drain").start()
        }
    }

    fun observe(id: String, waitSeconds: Long = 0): AndroidDrainObservation {
        val status = if (waitSeconds == 0L) gate.status(id)
        else gate.await(id, waitSeconds, TimeUnit.SECONDS)
        return AndroidDrainObservation(processNonce, status)
    }
}

/**
 * 桥的进程级交接点：`@Command` 存类型化回执 + 本次配置，`BoxService` 的工作线程取出并结账。
 *
 * # 为什么是进程级单例而不是把回执传给 Service
 *
 * `startForegroundService` 只能递 `Intent`（Parcelable 载荷），而 回执持有调用方的闭包，跨 `Intent` 传不了；生产规模配置几百 KB 也不该塞进 Binder 事务（`TransactionTooLarge`）。
 * 进程级单例是唯一的接法，与 `PolarisApplication` 同构（Go 侧回调也是靠它拿 Context）。
 *
 * # 状态机
 *
 * `Stopped → Starting → Started → Stopping → Stopped`，与 [`ServiceState`] 同名同义但**不是**
 * 第二份真值：这里存的是「桥欠着谁一个回执」，`BoxService.state` 存的是「服务自己走到哪一步」。
 * 桥必须自己记一份，否则「起核请求还没送到服务」这一小段窗口里 `BoxService` 还是 `Stopped`，
 * 第二次 `start` 会被放行、于是两个回执 抢同一条链路。
 */
internal object VpnBridge {
    private const val TAG = "PolarisVpnBridge"

    private data class StartSettlement(
        val reply: AndroidStartReply?,
        val request: MainStartRequest?,
        val failure: String?,
        val systemStarted: Boolean,
    )

    private var pendingStart: AndroidStartReply? = null
    private var pendingStop: AndroidStopReply? = null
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
    private var systemStatusEvents: AndroidLifecycleSink? = null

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

    fun beginStart(startRequest: MainStartRequest, reply: AndroidStartReply): Boolean =
        LegacySystemStartFence.admit {
            synchronized(this) {
                if (stopping || reservedTicket(startRequest.runId) != startRequest.nativeTicket) false
                else {
                    request = startRequest
                    pendingStart = reply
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

    /** Called only under the fence's A lock. The reply is delivered after A is released. */
    @Synchronized
    fun detachPendingForFence(): AndroidStartReply? {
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

    /** A reading host cannot register or replace the legacy event subscriber. */
    @Synchronized
    fun systemStartObservation(): AndroidSystemStartObservation? = systemStartObservationLocked()

    /** Only the existing bridge command may install its own invalidation subscriber. */
    @Synchronized
    fun systemStartObservationWithEvents(events: AndroidLifecycleSink): AndroidSystemStartObservation? {
        systemStatusEvents = events
        deliverRouting()
        return systemStartObservationLocked()
    }

    private fun systemStartObservationLocked(): AndroidSystemStartObservation? {
        check(Thread.holdsLock(this))
        val attempt = systemAttempt ?: return null
        return AndroidSystemStartObservation(
            when {
                attempt.closeFailure() != null -> AndroidSystemStartPhase.Unavailable
                stopping || attempt.revoked || (!starting && !running) -> AndroidSystemStartPhase.Closing
                running -> AndroidSystemStartPhase.Ready
                else -> AndroidSystemStartPhase.Starting
            },
            MainKernelExactTarget(attempt.runId, attempt.birthNonce),
        )
    }

    /** 只有这一轮此刻仍在跑才算数。 */
    @Synchronized
    fun adoptSystemStart(target: MainKernelExactTarget): Boolean {
        val observed = systemStartObservationLocked() ?: return false
        if (observed.target != target || observed.phase != AndroidSystemStartPhase.Ready) return false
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
        val sink = systemStatusEvents ?: return false
        val mode = waitingRouting ?: return true
        waitingRouting = null
        Handler(Looper.getMainLooper()).post {
            runCatching { sink.send(AndroidLifecycleNotice.SetRouting(mode)) }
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
        val reply = synchronized(this) {
            val pending = pendingStart
            if (pending != null) {
                request?.nativeTicket?.let(AndroidNativeMain::cancelBeforeBirth)
                pendingStart = null
                starting = false
            }
            pending
        }
        if (reply == null) {
            Log.i(TAG, "服务已在运行/起停中，忽略一次无人等待的起核意图（$error）")
            return
        }
        reply.complete(AndroidStartOutcome.Rejected(error, ANDROID_CORE_START_FAILED))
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
        code: String = ANDROID_CORE_START_FAILED,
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
        val (reply, startRequest, failure, wasSystemStarted) = settlement
        if (reply == null) {
            if (wasSystemStarted && attempt != null) publishSystemStatusChange(attempt)
            if (!wasSystemStarted) Log.i(TAG, "起核结账时没有待决的回执（error=$failure）")
            return failure == null
        }
        if (failure == null) {
            val delivered = runCatching {
                check(attempt != null && startRequest != null)
                reply.complete(AndroidStartOutcome.Ready(
                    MainKernelExactTarget(attempt.runId, attempt.birthNonce),
                    startRequest.configDigest,
                    startRequest.claim,
                    attempt.currentTunScope(),
                ))
            }
            if (delivered.isFailure) {
                synchronized(this) { if (request === startRequest) running = false }
                Log.e(TAG, "主核回执投递失败，关闭该 attempt", delivered.exceptionOrNull())
            }
            return delivered.isSuccess
        } else {
            runCatching { reply.complete(AndroidStartOutcome.Rejected(failure, code)) }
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
        val sink = systemStatusEvents ?: return null
        return {
            Handler(Looper.getMainLooper()).post {
                runCatching { sink.send(AndroidLifecycleNotice.SystemStartChanged) }
                    .onFailure { Log.e(TAG, "系统主核状态通知投递失败", it) }
            }
        }
    }

    private fun lifecycleDeliveryLocked(attempt: MainKernelAttempt<*>?, state: String): (() -> Unit)? {
        val terminal = when (state) {
            "unavailable" -> AndroidLifecycleNotice.Terminal.TerminalState.Unavailable
            "closed" -> AndroidLifecycleNotice.Terminal.TerminalState.Closed
            else -> error("Check failed.")
        }
        if (attempt == null) return null
        val sink = if (systemAttempt === attempt) systemStatusEvents else {
            val current = request as? MainStartRequest ?: return null
            if (current.runId != attempt.runId || current.nativeTicket != attempt.nativeTicket) return null
            current.lifecycleEvents
        } ?: return null
        val event = AndroidLifecycleNotice.Terminal(
            MainKernelExactTarget(attempt.runId, attempt.birthNonce),
            terminal,
        )
        return {
            Handler(Looper.getMainLooper()).post {
                runCatching { sink.send(event) }
                    .onFailure { Log.e(TAG, "主核状态事件投递失败", it) }
            }
        }
    }

    enum class StopAdmission { Started, AlreadyStopped, Busy }

    /** A second request must not replace the first pending Stop acknowledgement. */
    @Synchronized
    fun beginStop(reply: AndroidStopReply): StopAdmission {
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
        pendingStop = reply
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
        val stopReply = pendingStop
        pendingStop = null
        stopping = false
        val startReply = pendingStart
        if (startReply != null) request?.nativeTicket?.let(AndroidNativeMain::cancelBeforeBirth)
        pendingStart = null
        starting = false
        if (error != null) {
            // The core is not usable, but its ownership remains reserved until a later confirmed close.
            running = false
            stopping = true
            return@synchronized {
                terminal.forEach { it() }
                runCatching { startReply?.complete(AndroidStartOutcome.Rejected(error, ANDROID_CORE_START_FAILED)) }
                    .onFailure { Log.e(TAG, "起核失败回执投递失败", it) }
                runCatching { stopReply?.complete(error) }
                    .onFailure { Log.e(TAG, "停核失败回执投递失败", it) }
            }
        }
        running = false
        systemAttempt = null
        request = null
        // 服务在起核途中被停掉：起核请求 也要有回执，否则 Rust 侧只能等超时。
        return@synchronized {
            terminal.forEach { it() }
            runCatching { startReply?.complete(AndroidStartOutcome.Rejected("Android 隧道在起核途中被停止", ANDROID_CORE_START_FAILED)) }
                .onFailure { Log.e(TAG, "起核停机回执投递失败", it) }
            runCatching { stopReply?.complete(null) }
                .onFailure { Log.e(TAG, "停核回执投递失败", it) }
        }
    }

    /** 服务无论因何停下都结账；调用者不可持 registry R。 */
    fun finishStop(error: String? = null, attempt: MainKernelAttempt<*>? = null) { takeFinishStop(error, attempt).invoke() }
}
