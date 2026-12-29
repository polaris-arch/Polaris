package com.polaris2.app.vpn

import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit

/** A fresh platform callback belongs to one SDK registration of one attempt. */
internal interface NetworkMonitorEvents<N> {
    fun available(network: N)
    fun capabilitiesChanged(network: N, notVpn: Boolean = false)
    fun linkPropertiesChanged(network: N, interfaceName: String?)
    fun lost(network: N)
}

internal interface NetworkMonitorRegistration {
    fun register()
    fun unregister()
}

internal data class NetworkMonitorUpdate(val name: String, val index: Int,
    val expensive: Boolean = false, val constrained: Boolean = false)

internal data class NetworkMonitorSnapshot(val revoked: Boolean, val lookups: Int,
    val delivering: Int, val registering: Boolean, val registered: Boolean,
    val firstFailure: Throwable?)

/** Exact process-lived history, guarded by the coordinator metadata gate. Network identities stay private. */
internal data class DefaultNetworkObservationSnapshot(val sourceEpoch: String, val seq: String,
    val currentKnown: Boolean, val coverageGap: Boolean, val settledLoss: Boolean)

internal class DefaultNetworkObservation<N>(private val sourceEpoch: String = java.util.UUID.randomUUID().toString()) {
    private var session: Any? = null
    private var candidate: N? = null
    private var anchor: N? = null
    private var seq = 0L
    private var currentKnown = false
    private var coverageGap = true
    private var lostAtNanos: Long? = null

    fun start(token: Any) { session = token; candidate = null; currentKnown = false; lostAtNanos = null }
    fun available(token: Any, network: N) {
        if (session !== token) return
        candidate = network
        currentKnown = false
        lostAtNanos = null
    }
    fun capabilities(token: Any, network: N, notVpn: Boolean) {
        if (session !== token || candidate != network) return
        if (!notVpn) { currentKnown = false; coverageGap = true; return }
        val previous = anchor
        if (previous != null && previous != network) {
            // Exhaustion becomes unavailable rather than wrapping and inventing a baseline.
            if (seq == Long.MAX_VALUE) { currentKnown = false; coverageGap = true; return }
            seq++
        }
        anchor = network
        currentKnown = true
    }
    fun lost(token: Any, network: N, nowNanos: Long = System.nanoTime()) {
        if (session !== token || candidate != network) return
        lostAtNanos = nowNanos.takeIf { currentKnown }
        candidate = null
        currentKnown = false
        coverageGap = true
    }
    fun stop(token: Any) {
        if (session !== token) return
        session = null
        candidate = null
        currentKnown = false
        coverageGap = true
        lostAtNanos = null
        // Keep source, known anchor and every confirmed change across attempt restarts.
    }
    fun confirmedNetwork(): N? = if (currentKnown) candidate else null

    fun snapshot(nowNanos: Long = System.nanoTime()) = DefaultNetworkObservationSnapshot(
        sourceEpoch, seq.toString(), currentKnown, coverageGap,
        // Match the desktop network watcher's 1.5s settle window. No separate timer.
        lostAtNanos?.let { nowNanos - it >= 1_500_000_000L } == true,
    )
}

/** All publication/revocation/permits use this small metadata gate. SDK and JNI never hold it. */
internal class NetworkMonitorCoordinator<N, L>(
    private val registration: (NetworkMonitorEvents<N>) -> NetworkMonitorRegistration,
    private val initialNetwork: () -> N?,
    private val lookup: (N, String?) -> NetworkMonitorUpdate?,
    private val identity: (L) -> String,
    private val deliver: (L, NetworkMonitorUpdate) -> Unit,
) {
    private enum class Event { Available, Capabilities, LinkProperties, Lost }

    @Suppress("PLATFORM_CLASS_MAPPED_TO_KOTLIN") // Retry waits on the same monitor used to admit new events.
    private val gate = Object()
    private var active: NetworkMonitorSession<N, L>? = null
    private val observation = DefaultNetworkObservation<N>()
    fun networkObservation() = synchronized(gate) { observation.snapshot() }
    val defaultNetwork: N? get() = synchronized(gate) { active?.network }
    // DNS must wait for capability confirmation. Interface discovery can use the initial snapshot.
    val confirmedPhysicalNetwork: N? get() = synchronized(gate) {
        if (active?.registered == true) observation.confirmedNetwork() else null
    }

    fun createSession(): NetworkMonitorSession<N, L> = NetworkMonitorSession(this)

    internal fun makeRegistration(session: NetworkMonitorSession<N, L>): NetworkMonitorRegistration =
        registration(object : NetworkMonitorEvents<N> {
            override fun available(network: N) = event(session, network, Event.Available)
            override fun capabilitiesChanged(network: N, notVpn: Boolean) =
                event(session, network, Event.Capabilities, notVpn = notVpn)
            override fun linkPropertiesChanged(network: N, interfaceName: String?) =
                event(session, network, Event.LinkProperties, interfaceName = interfaceName)
            override fun lost(network: N) = event(session, network, Event.Lost)
        })

    internal fun start(session: NetworkMonitorSession<N, L>) {
        val revision = synchronized(gate) {
            check(!session.revoked) { "android: 默认网络 session 已撤销" }
            if (session.started) return
            check(active == null || active === session) { "android: 默认网络仍归上一 attempt" }
            session.started = true
            session.registering = true
            active = session
            observation.start(session)
            session.revision
        }
        try {
            session.sdk.register()
        } catch (error: Throwable) {
            synchronized(gate) {
                session.registering = false
                recordFailure(session, error)
            }
            fence(session)
            // Registration may throw after publishing a request. Revoke before
            // exact compensation, and keep the first error if compensation fails.
            unregister(session)
            throw error
        }
        val revoked = synchronized(gate) {
            session.registering = false
            session.registered = true
            session.revoked
        }
        if (revoked) {
            stop(session)
            return
        }
        val initial = try { initialNetwork() } catch (error: Throwable) {
            synchronized(gate) { recordFailure(session, error) }
            stop(session)
            throw error
        }
        val launch = synchronized(gate) {
            // A callback received during register/activeNetwork lookup wins.
            if (active !== session || session.revoked || session.revision != revision) null
            else {
                session.network = initial
                session.revision++
                enqueue(session)
            }
        }
        if (launch == true) dispatch(session)
    }

    private fun event(session: NetworkMonitorSession<N, L>, network: N, kind: Event,
                      notVpn: Boolean = false, interfaceName: String? = null) {
        val launch = synchronized(gate) {
            if (active !== session || session.revoked || !session.started) return
            // The callback object is immutable and unique to this session's SDK
            // registration. Even equal Network values cannot cross this identity.
            if (kind != Event.Available && session.network != network) return
            when (kind) {
                Event.Available -> {
                    observation.available(session, network)
                    if (session.network != network) session.interfaceName = null
                    session.network = network
                }
                Event.Capabilities -> observation.capabilities(session, network, notVpn)
                Event.LinkProperties -> session.interfaceName = interfaceName
                Event.Lost -> {
                    observation.lost(session, network)
                    session.network = null
                    session.interfaceName = null
                }
            }
            session.revision++
            enqueue(session)
        }
        if (launch == true) dispatch(session)
    }

    internal fun startListener(session: NetworkMonitorSession<N, L>, listener: L) {
        val incarnation = trustedIdentity(listener)
        val launch = synchronized(gate) {
            check(!session.revoked) { "android: 默认网络 session 已撤销" }
            val previous = session.current
            if (previous?.identity == incarnation) return // proxy identity is irrelevant
            check(incarnation > session.closedThrough && incarnation > session.startedThrough) {
                "android: 默认网络 native incarnation 已撤销或过时"
            }
            previous?.let { seal(it) }
            session.startedThrough = incarnation
            session.current = NetworkMonitorSession.Listener(incarnation, listener)
            if (active === session && session.started) enqueue(session) else null
        }
        if (launch == true) dispatch(session)
    }

    internal fun closeListener(session: NetworkMonitorSession<N, L>, listener: L) {
        val incarnation = trustedIdentity(listener)
        synchronized(gate) {
            // This entry is only bound to the original Go platform/session, never
            // an arbitrary bridge ID. Close before a delayed Start is remembered.
            session.closedThrough = maxOf(session.closedThrough, incarnation)
            session.current?.takeIf { it.identity == incarnation }?.let {
                seal(it)
                session.current = null
            }
        }
    }

    private fun trustedIdentity(listener: L): Long {
        val value = identity(listener)
        val number = value.toLongOrNull()
        require(number != null && number > 0 && number.toString() == value) {
            "android: 无效默认网络 native incarnation"
        }
        return number
    }

    private fun enqueue(session: NetworkMonitorSession<N, L>): Boolean {
        val listener = session.current ?: return false
        if (listener.sealed) return false
        listener.pending = NetworkMonitorSession.Work(session.network, session.interfaceName, session.revision)
        // Coalesce across listener replacements as well as network revisions.
        // There is only one admitted pump per original session, including queued work.
        if (session.pumpRunning) {
            gate.notifyAll()
            return false
        }
        session.pumpRunning = true
        session.lookups++
        return true
    }

    private fun dispatch(session: NetworkMonitorSession<N, L>) {
        try { session.worker.execute { pump(session) } }
        catch (error: java.util.concurrent.RejectedExecutionException) {
            synchronized(gate) {
                session.pumpRunning = false
                session.lookups--
                // A fence may shut the executor between admission and submission.
                if (!session.revoked) recordFailure(session, error)
            }
        }
    }

    private fun seal(listener: NetworkMonitorSession.Listener<N, L>) {
        listener.sealed = true
        listener.pending = null
        listener.value = null // an already permitted JNI stack keeps its exact local value
        gate.notifyAll()
    }

    private fun isCurrent(session: NetworkMonitorSession<N, L>, listener: NetworkMonitorSession.Listener<N, L>,
                          work: NetworkMonitorSession.Work<N>): Boolean =
        active === session && !session.revoked && session.current === listener && session.revision == work.revision

    private fun resolve(session: NetworkMonitorSession<N, L>, listener: NetworkMonitorSession.Listener<N, L>,
                        work: NetworkMonitorSession.Work<N>): NetworkMonitorUpdate? {
        val network = work.network ?: return NetworkMonitorUpdate("", -1)
        var failures = 0
        while (true) {
            lookup(network, work.interfaceName)?.let { return it }
            // The selected interface can appear after the initial fast attempts,
            // even if Android does not send another callback. A newer event or
            // close wakes this same pump immediately and takes priority.
            synchronized(gate) {
                if (!isCurrent(session, listener, work)) return null
                gate.wait(if (++failures < 10) 100L else 1_000L)
                if (!isCurrent(session, listener, work)) return null
            }
        }
    }

    private fun pump(session: NetworkMonitorSession<N, L>) {
        while (true) {
            val next = synchronized(gate) {
                val listener = session.current
                val pending = listener?.pending
                if (listener != null) listener.pending = null
                if (pending == null || listener.sealed || session.revoked) {
                    session.pumpRunning = false
                    session.lookups--
                    null
                } else listener to pending
            } ?: return
            val (listener, work) = next
            try {
                val update = resolve(session, listener, work) ?: continue
                val target = synchronized(gate) {
                    if (!isCurrent(session, listener, work)) null
                    else listener.value?.also { session.delivering++ }
                } ?: continue
                try { deliver(target, update) }
                finally { synchronized(gate) { session.delivering-- } }
            } catch (error: Throwable) {
                synchronized(gate) { recordFailure(session, error) }
                // Drain the latest retained event after actual JNI/lookup return;
                // error handling cannot strand an event queued during delivery.
            }
        }
    }

    internal fun fence(session: NetworkMonitorSession<N, L>) = synchronized(gate) {
        session.revoked = true
        session.current?.let { seal(it) }
        session.current = null
        session.network = null
        if (active === session) { observation.stop(session); active = null }
        // Do not interrupt/join an admitted JNI call, or drop a queued admission.
        // It drains normally and remains visible in lookups/delivering until return.
        session.worker.shutdown()
    }

    internal fun stop(session: NetworkMonitorSession<N, L>) {
        fence(session)
        val unregister = synchronized(gate) {
            if (!session.registered) false else { session.registered = false; true }
        }
        if (unregister) unregister(session)
    }

    private fun unregister(session: NetworkMonitorSession<N, L>) {
        try { session.sdk.unregister() }
        catch (error: Throwable) { synchronized(gate) { recordFailure(session, error) } }
    }

    private fun recordFailure(session: NetworkMonitorSession<N, L>, error: Throwable) {
        if (session.firstFailure == null) session.firstFailure = error
    }

    internal fun network(session: NetworkMonitorSession<N, L>): N? = synchronized(gate) { session.network }
    internal fun confirmedPhysicalNetwork(session: NetworkMonitorSession<N, L>): N? = synchronized(gate) {
        if (active === session && session.registered) observation.confirmedNetwork() else null
    }

    internal fun snapshot(session: NetworkMonitorSession<N, L>) = synchronized(gate) {
        NetworkMonitorSnapshot(session.revoked, session.lookups, session.delivering,
            session.registering, session.registered, session.firstFailure)
    }
}

internal class NetworkMonitorSession<N, L> internal constructor(private val owner: NetworkMonitorCoordinator<N, L>) {
    internal class Listener<N, L>(val identity: Long, var value: L?) {
        var sealed = false
        var pending: Work<N>? = null
    }
    internal data class Work<N>(val network: N?, val interfaceName: String?, val revision: Long)
    internal var network: N? = null
    internal var interfaceName: String? = null
    internal var revision = 0L
    internal var revoked = false
    internal var started = false
    internal var registering = false
    internal var registered = false
    internal var current: Listener<N, L>? = null
    internal var startedThrough = 0L
    internal var closedThrough = 0L
    internal val worker = ThreadPoolExecutor(0, 1, 10, TimeUnit.SECONDS,
        ArrayBlockingQueue<Runnable>(1), { Thread(it, "polaris-network-observer") },
        ThreadPoolExecutor.AbortPolicy())
    internal var pumpRunning = false
    internal var lookups = 0
    internal var delivering = 0
    internal var firstFailure: Throwable? = null
    internal val sdk = owner.makeRegistration(this)
    val defaultNetwork: N? get() = owner.network(this)
    val confirmedPhysicalNetwork: N? get() = owner.confirmedPhysicalNetwork(this)
    fun start() = owner.start(this)
    fun startListener(listener: L) = owner.startListener(this, listener)
    fun closeListener(listener: L) = owner.closeListener(this, listener)
    fun beginClose() = owner.fence(this)
    fun stop() = owner.stop(this)
    fun snapshot() = owner.snapshot(this)
}
