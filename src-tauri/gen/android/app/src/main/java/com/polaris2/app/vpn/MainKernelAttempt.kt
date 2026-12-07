package com.polaris2.app.vpn

import java.util.concurrent.CompletableFuture
import java.util.concurrent.atomic.AtomicBoolean
import java.io.Closeable
import java.util.UUID

/** One main-core generation. Stop owns its close even when the factory has not returned yet. */
internal data class TunScope(
    val autoRoute: Boolean,
    val routes: List<String>,
    val excludedRoutes: List<String>,
    val skippedExcludes: List<String>,
    val allowedPackages: List<String>,
    val excludedPackages: List<String>,
    val skippedPackages: List<String>,
)

internal class MainKernelAttempt<Server>(
    val systemStartGeneration: Long = 0L,
    val runId: String = UUID.randomUUID().toString(),
    val nativeTicket: AndroidNativeAdmission.Ticket? = null,
    /** Established before registry/native publication; reload never replaces it. */
    val dns: MainAttemptDns? = null,
    val network: NetworkMonitorSession<android.net.Network, io.nekohasekai.libbox.InterfaceUpdateListener>? = null,
) {
    /** Created by this attempt, never supplied by a bridge caller or reused after Service recreation. */
    val birthNonce: String = UUID.randomUUID().toString()
    @Volatile var tailscaleStore: AndroidTailscaleStoreCustody? = null
        private set
    /** Published only after this attempt's current native incarnation passes protocol admission. */
    @Volatile var runtimeAdmission: RuntimeProtocolAdmission? = null
    @Volatile var associatedWifi: AssociatedWifi? = null
    @Volatile private var runtimeTailscaleServer: Server? = null
    @Volatile var runtimeTailscaleQuarantined = false

    fun registerRuntimeTailscale(server: Server, install: () -> Boolean): Boolean {
        check(Thread.holdsLock(operationLock) && !revoked && prepared.getNow(null) === server)
        check(runtimeTailscaleServer == null)
        if (!install()) return false
        runtimeTailscaleServer = server
        return true
    }

    fun runtimeTailscaleRegistered(server: Any? = prepared.getNow(null)): Boolean =
        server != null && !revoked && runtimeTailscaleServer === server

    fun bindTailscaleStore(ledger: AndroidNativeAdmission): AndroidTailscaleStoreCustody = synchronized(operationLock) {
        tailscaleStore ?: ledger.bindTailscaleStore(checkNotNull(nativeTicket), birthNonce).also { tailscaleStore = it }
    }
    private val closeLaunched = AtomicBoolean(false)
    /** Native Close joins this generation's Start/Reload before it can release ownership. */
    val operationLock = Any()
    /** Sticky: ordinary CommandServer close cannot prove rollback of failed box.New. */
    @Volatile var constructionUnknown = false
        private set
    @Volatile var dualModeApiPort: Int? = null
    /** Set only by an explicit disconnect, never by failed-start cleanup. */
    @Volatile var clearReconnectNoticeOnClose = false
    @Volatile var revoked = false
        private set
    val prepared = CompletableFuture<Server?>()
    val closed = CompletableFuture<Throwable?>()
    /** Completed only after this exact owner has been removed from the process registry. */
    val released = CompletableFuture<Unit>()
    private var tun: Closeable? = null
    private var tunScope: TunScope? = null
    private var tunScopeProvider: (() -> TunScope?)? = null
    @Volatile private var startAcknowledged = false

    fun markConstructionUnknown() {
        check(Thread.holdsLock(operationLock))
        constructionUnknown = true
    }

    fun closeFailure(): Throwable? = if (!closed.isDone) null else
        runCatching { closed.getNow(null) }.fold({ it }, { it })

    fun closeSucceeded(): Boolean = closed.isDone && closeFailure() == null

    fun preparationSkipped(): Boolean = prepared.isDone &&
        !prepared.isCompletedExceptionally && prepared.getNow(null) == null

    fun acknowledgeStart() = synchronized(this) {
        check(!revoked) { "旧主核已撤销，不能登记启动回执" }
        startAcknowledged = true
    }

    fun ownershipState(): String = when {
        revoked && closeFailure() != null -> "cleanupUnknown"
        revoked -> "closing"
        startAcknowledged -> "acknowledged"
        else -> "starting"
    }

    /** The caller also holds BoxService's short state lock. */
    fun installTun(value: Closeable, scope: TunScope): Closeable? = synchronized(this) {
        check(!revoked) { "旧主核已撤销，拒收迟到的 VPN fd" }
        check(tunScopeProvider == null) { "android: legacy install cannot replace graph-owned TUN custody" }
        val previous = tun
        tun = value
        tunScope = scope
        tunScopeProvider = null
        previous
    }

    /** Bind original-FD custody before any native session can produce a descriptor. */
    fun bindTunOwner(value: Closeable, scope: () -> TunScope?) = synchronized(this) {
        check(!revoked && tun == null) { "android: native TUN owner already bound or revoked" }
        tun = value
        tunScopeProvider = scope
    }

    fun currentTunScope(): TunScope? {
        val snapshot = synchronized(this) {
            if (revoked || tun == null) return null
            tunScopeProvider to tunScope
        }
        // Do not hold the attempt monitor across a receipt getter/native owner lock.
        val provider = snapshot.first
        val result = if (provider == null) snapshot.second else provider()
        return if (revoked) null else result
    }

    fun nativeTunForRouteUpdate(): AndroidNativeTunBridge? = synchronized(this) {
        if (revoked || !startAcknowledged) null else tun as? AndroidNativeTunBridge
    }

    /** The detached fd is closed by the Stop job outside BoxService's lock. */
    fun revokeAndDetachTun(): Closeable? {
        val previous = synchronized(this) {
            revoked = true
            val detached = tun
            tun = null
            tunScope = null
            tunScopeProvider = null
            detached
        }
        // Stop still holds BoxService's short state lock. This fence performs
        // no JNI/SDK call or wait, and precedes prepared/native-close waits.
        network?.beginClose()
        dns?.beginClose()
        return previous
    }
    fun publish(server: Server) { check(prepared.complete(server)) }
    fun skipPreparation() { prepared.complete(null) }

    /** The job is never cancelled by an IPC timeout; late publication still reaches this close. */
    fun closeOnce(action: (Server?) -> Unit) {
        if (!closeLaunched.compareAndSet(false, true)) return
        Thread({
            val failure = runCatching { action(prepared.get()) }.exceptionOrNull()
            closed.complete(failure)
        }, "polaris-main-close").start()
    }
}

/** A Service can be recreated while the previous instance's native close is unresolved. */
internal val MainKernelAttemptRegistry = MainKernelAttemptLedger()

internal class MainKernelOwner(
    val attempt: MainKernelAttempt<*>,
    val requestClose: (() -> Unit)?,
)

internal data class MainKernelExactTarget(val runId: String, val birthNonce: String) {
    fun isValid(): Boolean = runId.isNotBlank() && runId == runId.trim() && runId.length <= 128 &&
        birthNonce.isNotBlank() && birthNonce == birthNonce.trim() && birthNonce.length <= 128
}

internal data class MainKernelExactResult(
    val target: MainKernelExactTarget,
    val state: String,
    val reason: String? = null,
)

internal data class MainKernelExactClose(
    val result: MainKernelExactResult,
    val owner: MainKernelOwner? = null,
)

internal class MainKernelAttemptLedger {
    private var owner: MainKernelAttempt<*>? = null
    private var ownerClose: (() -> Unit)? = null
    /** Only this process's confirmed native close may establish an AlreadyGone fact. */
    private var lastReleased: MainKernelExactTarget? = null

    private fun MainKernelAttempt<*>.exactTarget() = MainKernelExactTarget(runId, birthNonce)

    @Synchronized
    fun exactStatus(target: MainKernelExactTarget): MainKernelExactResult {
        if (!target.isValid()) return MainKernelExactResult(target, "Unknown", "invalid-target")
        val current = owner
        if (current?.exactTarget() == target) {
            return if (current.closeFailure() != null)
                MainKernelExactResult(target, "Unknown", "cleanup-unknown")
            else MainKernelExactResult(target, "Busy")
        }
        if (lastReleased == target) return MainKernelExactResult(target, "AlreadyGone")
        return MainKernelExactResult(target, "Unknown", if (current == null) "target-not-observed" else "different-owner")
    }

    /** Choose the exact attempt under the registry lock; invoke its callback only after releasing it. */
    @Synchronized
    fun exactCloseTarget(target: MainKernelExactTarget): MainKernelExactClose {
        val status = exactStatus(target)
        if (status.state != "Busy") return MainKernelExactClose(status)
        val current = owner ?: return MainKernelExactClose(MainKernelExactResult(target, "Unknown", "owner-lost"))
        val close = ownerClose ?: return MainKernelExactClose(MainKernelExactResult(target, "Unknown", "exact-close-unavailable"))
        return MainKernelExactClose(status, MainKernelOwner(current, close))
    }

    @Synchronized
    fun claim(attempt: MainKernelAttempt<*>, requestClose: (() -> Unit)? = null): Boolean {
        if (owner != null) return false
        owner = attempt
        ownerClose = requestClose
        return true
    }

    @Synchronized
    fun ownerForDrain(): MainKernelOwner? = owner?.let { MainKernelOwner(it, ownerClose) }

    /** Bridge Stop was already settled, but native close may still own this exact
     * attempt. Mark it before looking for a marker: a rejected SystemStart writes
     * its notice after finishStart, so Stop can arrive before that write. Only a
     * vacant registry may remove a marker observed under this same decision. */
    @Synchronized
    fun requestReconnectNoticeDismissal(
        readNoticeOwner: () -> String?,
        clearIfOwner: (String) -> Boolean,
    ): Boolean {
        val current = owner
        if (current != null) {
            current.clearReconnectNoticeOnClose = true
            return true
        }
        val markerOwner = readNoticeOwner() ?: return false
        return clearIfOwner(markerOwner)
    }

    @Synchronized
    fun isCurrent(attempt: MainKernelAttempt<*>): Boolean = owner === attempt

    @Synchronized
    fun isVacant(): Boolean = owner == null

    /** "acknowledged" is a start result, not a post-start process liveness probe. */
    @Synchronized
    fun snapshot(): Pair<String, String?> = owner?.let { it.ownershipState() to it.runId } ?: ("absent" to null)

    /** Registry identity and fd publication are one decision, including Service recreation. */
    @Synchronized
    fun installTun(attempt: MainKernelAttempt<*>, value: Closeable, scope: TunScope): Closeable? {
        check(owner === attempt) { "旧主核已失去 TUN 所有权" }
        return attempt.installTun(value, scope)
    }

    @Synchronized
    fun bindTunOwner(attempt: MainKernelAttempt<*>, value: Closeable, scope: () -> TunScope?) {
        check(owner === attempt) { "android: native TUN attempt lost registry ownership" }
        attempt.bindTunOwner(value, scope)
    }

    /** No factory was started, so this rejected system intent owns no native server. */
    fun abandon(attempt: MainKernelAttempt<*>): Boolean {
        val abandoned = synchronized(this) {
            if (owner !== attempt || !attempt.preparationSkipped()) false
            else {
                owner = null
                ownerClose = null
                true
            }
        }
        if (abandoned) attempt.released.complete(Unit)
        return abandoned
    }

    /** Keep the bridge acknowledgement and owner release atomic against a new Service claim. */
    fun completeAfterClose(attempt: MainKernelAttempt<*>, action: () -> Unit): Boolean {
        val completed = synchronized(this) {
            if (owner !== attempt || !attempt.closeSucceeded()) false
            else {
                action()
                lastReleased = attempt.exactTarget()
                owner = null
                ownerClose = null
                true
            }
        }
        if (completed) attempt.released.complete(Unit)
        return completed
    }
}
