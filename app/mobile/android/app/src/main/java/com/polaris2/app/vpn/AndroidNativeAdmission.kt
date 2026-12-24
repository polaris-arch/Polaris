package com.polaris2.app.vpn

import android.content.Context
import com.polaris2.app.AndroidRuntimePaths
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import java.io.File
import java.util.UUID
import java.security.MessageDigest
import org.json.JSONArray
import org.json.JSONObject

/** The result of one cold-process stat. Only ENOENT opens native admission. */
internal enum class RequiredMarkerProof { Absent, PresentOrUnknown }

internal enum class AndroidNativeProducer(val wireName: String) {
    MainBridge("main.bridge"), MainSystem("main.system"), MainClose("main.close"),
    MainReload("main.reload"), LoginStart("login.start"), LoginClose("login.close"),
    SpeedtestStart("speedtest.start"), SpeedtestClose("speedtest.close"),
    ValidationCheckConfig("validation.checkConfig"),
    TargetlessStop("control.targetlessStop"), TargetlessReload("control.targetlessReload"),
}

/** Build-time wiring manifest. A producer is listed only after all its entry and close paths are tested. */
// Android 的 org.json 没有 `JSONObject.similar`（那是 JVM 单测依赖 org.json:json 才有的方法），
// 结构相等在这里自己判：键集相同、逐值相等，数值按大小比（1 与 1.0 相等）。
private fun sameJson(left: Any?, right: Any?): Boolean = when {
    left is JSONObject && right is JSONObject ->
        left.length() == right.length() &&
            left.keys().asSequence().all { right.has(it) && sameJson(left.get(it), right.get(it)) }
    left is JSONArray && right is JSONArray ->
        left.length() == right.length() && (0 until left.length()).all { sameJson(left.get(it), right.get(it)) }
    left is Number && right is Number ->
        java.math.BigDecimal(left.toString()).compareTo(java.math.BigDecimal(right.toString())) == 0
    else -> left == right
}

internal object AndroidNativeCoverage {
    const val PROTOCOL_VERSION = 1
    val requiredProducers = AndroidNativeProducer.entries.map(AndroidNativeProducer::wireName).toSet()
    // Only installed adapters can declare capabilities. Incomplete families keep
    // the verifier closed even when the captured ticket list happens to be empty.
    val wiredProducers: Set<String> get() =
        (AndroidNativeMain.capabilities + AndroidNativeValidation.capabilities + TransientSpeedtestSessions.capabilities +
            TransientLoginNativeOwner.capabilities)
            .map(AndroidNativeProducer::wireName).toSet()
}

/** Frozen membership plus live terminal facts; no field on its own asserts NoOldCore. */
internal data class AndroidDrainReceipt(
    val protocolVersion: Int,
    val coveredProducers: List<String>,
    val coverageComplete: Boolean,
    val processNonce: String,
    val fenceId: String,
    val markerProof: RequiredMarkerProof?,
    val sealedRevision: Long,
    val revision: Long,
    val capturedCount: Int,
    val captured: List<AndroidNativeAdmission.Entry>,
)

/** Pure process ledger. Its monitor protects only state; callers do all I/O and JNI outside it. */
internal class AndroidNativeAdmission(
    val processNonce: String = UUID.randomUUID().toString(),
    private val coveredProducers: Set<String> = AndroidNativeCoverage.wiredProducers,
    private val maxMetadataRecords: Int = DEFAULT_MAX_METADATA_RECORDS,
    private val transientOwnersIdle: () -> Boolean = { true },
) {
    init {
        require(validId(processNonce, 128)) { "invalid native process nonce" }
        require(AndroidNativeCoverage.requiredProducers.containsAll(coveredProducers)) { "invalid native coverage manifest" }
        require(maxMetadataRecords in 1..DEFAULT_MAX_METADATA_RECORDS) { "invalid native metadata budget" }
    }
    enum class Kind { Main, Login, Speedtest, CheckConfig, TargetlessStop, TargetlessReload }
    enum class State { Reserved, BirthEntered, CancelledBeforeBirth, ClosedExact, Completed, Unknown, ValidationCleanupUnknown }
    internal enum class RuntimeWriterOutcome { Held, ClosedConfirmed, NoAcquisition }
    internal data class RuntimeWriterHistory(
        val scope: RuntimeTailscaleWriterScope,
        val statePaths: RuntimeTailscaleStatePaths,
        val outcome: RuntimeWriterOutcome,
        val acknowledged: Boolean = false,
    )
    data class Ticket(val id: String, val kind: Kind, val logicalId: String)
    data class Entry(val ticket: Ticket, val state: State,
        internal val store: AndroidTailscaleStoreCustody? = null,
        internal val validation: AndroidTailscaleValidationScope? = null,
        internal val parent: Ticket? = null,
        internal val targetAction: Pair<String, String>? = null,
        internal val scopedCloseRequest: String? = null,
        internal val scopedBytes: Int = 0,
        internal val warm: Warm? = null,
        internal val runtimeWriters: Map<String, RuntimeWriterHistory> = emptyMap(),
        internal val runtimeWriterBytes: Int = 0)
    internal class Warm(val tuple: JSONObject, val bytes: Int) {
        var claimed = false
        var registrationOpen = false
        var configBound = false
        var child: Ticket? = null
        var finished = false
    }
    open class AdmissionClosed(message: String = "android: native admission is closed") : IllegalStateException(message)
    class CapacityClosed : AdmissionClosed(CAPACITY_MESSAGE)
    data class MetadataUsage(val entries: Int, val consumedOwners: Int, val limit: Int, val capacityClosed: Boolean, val runtimeActions: Int = 0) {
        val records: Int get() = entries + consumedOwners + runtimeActions
    }

    private val lock = Any()
    private var bootstrap: RequiredMarkerProof? = null
    private var fenceId: String? = null
    private var sealedRevision = 0L
    private var revision = 0L
    private var capacityClosed = false
    private var idleProcessExit = false
    private val entries = LinkedHashMap<String, Entry>()
    private val usedOwners = HashMap<Pair<Kind, String>, Ticket?>()
    private var captured = emptyList<String>()
    // Reserved at begin, retained through finish: a lost ACK must not consume
    // the only release proof. The existing metadata budget bounds this history.
    private data class RuntimeAction(val stateFile: String, val released: Boolean)
    private val runtimeActions = HashMap<Pair<String, String>, RuntimeAction>()

    /** Called once after a marker stat made outside [lock]. An uncertain result never opens. */
    fun bootstrap(proof: RequiredMarkerProof) = synchronized(lock) {
        check(bootstrap == null) { "native admission already bootstrapped" }
        bootstrap = proof
        revision++
    }

    /** Fence new births while checking the live native and Rust owners outside the ledger lock. */
    fun admitIdleProcessExit(commit: () -> Boolean): Boolean {
        synchronized(lock) {
            if (idleProcessExit || fenceId != null || bootstrap == null || entries.values.any {
                it.ticket.kind == Kind.Main && it.state in setOf(State.Reserved, State.BirthEntered)
            }) return false
            idleProcessExit = true
        }
        var committed = false
        try {
            committed = transientOwnersIdle() && commit()
            return committed
        } finally {
            if (!committed) synchronized(lock) { idleProcessExit = false }
        }
    }

    fun reserveOwner(kind: Kind, logicalId: String): Ticket {
        require(kind in OWNER_KINDS)
        synchronized(lock) {
            val original = usedOwners[kind to logicalId]?.let { entries[it.id] }
            val warm = original?.warm
            if (warm != null && kind == Kind.Login) {
                check(!warm.finished && !warm.claimed && original.state == State.Reserved &&
                    original.targetAction != null && fenceId == null && !capacityClosed && !idleProcessExit) { "nativeRetirementUnknown" }
                warm.claimed = true
                warm.registrationOpen = true
                revision++
                return original.ticket
            }
        }
        return reserve(kind, logicalId, owner = true)
    }
    fun reserveOperation(kind: Kind): Ticket {
        require(kind !in OWNER_KINDS)
        return reserve(kind, UUID.randomUUID().toString(), owner = false)
    }

    private fun reserve(kind: Kind, logicalId: String, owner: Boolean): Ticket {
        val ticket = Ticket(UUID.randomUUID().toString(), kind, logicalId)
        return synchronized(lock) {
            if (capacityClosed) throw CapacityClosed()
            if (fenceId != null || idleProcessExit || bootstrap != RequiredMarkerProof.Absent) throw AdmissionClosed()
            require(validId(logicalId, 256)) { "invalid native owner identity" }
            check(!entries.containsKey(ticket.id)) { "native ticket collision" }
            if (owner) check(!usedOwners.containsKey(kind to logicalId)) { "native owner identity was already consumed" }
            requireCapacityLocked(if (owner) 2 else 1)
            if (owner) usedOwners[kind to logicalId] = ticket
            entries[ticket.id] = Entry(ticket, State.Reserved)
            revision++
            closeIfFullLocked()
            ticket
        }
    }

    /** A worker must call this immediately before crossing a native factory/JNI boundary. */
    fun enterBirth(ticket: Ticket): Boolean = synchronized(lock) {
        val current = entries[ticket.id] ?: return@synchronized false
        if (!birthAllowedLocked(ticket)) return@synchronized false
        entries[ticket.id] = current.copy(state = State.BirthEntered)
        revision++
        true
    }

    /** A preflight before disrupting another owner; enterBirth still rechecks at the native boundary. */
    fun birthAllowed(ticket: Ticket): Boolean = synchronized(lock) { birthAllowedLocked(ticket) }
    private fun birthAllowedLocked(ticket: Ticket): Boolean = entries[ticket.id]?.let {
        it.ticket == ticket && it.state == State.Reserved && fenceId == null && !capacityClosed && !idleProcessExit &&
            (entries.values.none { entry -> entry.targetAction != null } || warmBirthAllowedLocked(ticket))
    } == true

    private fun warmBirthAllowedLocked(ticket: Ticket): Boolean {
        val owner = entries.values.firstOrNull { it.warm != null && (it.ticket == ticket || it.warm.child == ticket) } ?: return false
        val warm = checkNotNull(owner.warm)
        if (owner.targetAction == null || warm.finished || !warm.claimed || warm.registrationOpen || !warm.configBound) return false
        return if (owner.ticket == ticket) warm.child?.let { entries[it.id]?.state == State.Reserved } == true
            else owner.state == State.BirthEntered && warm.child == ticket
    }

    fun isWarmLogin(ticket: Ticket): Boolean = synchronized(lock) { entries[ticket.id]?.takeIf { it.ticket == ticket }?.warm != null }

    fun bindWarmConfig(ticket: Ticket, config: String) {
        val digest = AndroidTailscaleStoreCustody.digest(config)
        val noAuth = AndroidTailscaleStoreCustody.noAuthConfig(config)
        synchronized(lock) {
            val owner = checkNotNull(entries[ticket.id]); val warm = owner.warm ?: return
            check(owner.ticket == ticket && owner.state == State.Reserved && warm.claimed && !warm.finished)
            check(noAuth && digest == warm.tuple.getJSONObject("validation").getJSONObject("validation").getString("configDigest")) { "nativeRetirementUnknown" }
            warm.configBound = true
        }
    }

    fun reserveWarmValidation(ticket: Ticket): Ticket = synchronized(lock) {
        val owner = checkNotNull(entries[ticket.id]); val warm = checkNotNull(owner.warm)
        check(owner.ticket == ticket && owner.state == State.Reserved && owner.targetAction != null &&
            warm.claimed && warm.configBound && warm.registrationOpen && warm.child == null && !warm.finished)
        val child = reserveOperation(Kind.CheckConfig)
        warm.child = child
        warm.registrationOpen = false
        revision++
        child
    }

    /** Original synchronous preparation has finished reserving (or failed before reserving) its child. */
    fun finishWarmPreparation(ticket: Ticket) = synchronized(lock) {
        entries[ticket.id]?.takeIf { it.ticket == ticket }?.warm?.let { it.registrationOpen = false; revision++ }
    }

    fun checkWarmValidationConfig(ticket: Ticket, config: String) {
        val digest = AndroidTailscaleStoreCustody.digest(config)
        synchronized(lock) {
            val warm = entries.values.firstOrNull { it.warm?.child == ticket }?.warm ?: return
            check(digest == warm.tuple.getJSONObject("validation").getJSONObject("validation").getString("configDigest")) { "nativeRetirementUnknown" }
        }
    }

    /** A reservation cancelled before native birth is a positive terminal fact. */
    fun cancelBeforeBirth(ticket: Ticket): Boolean = settle(ticket, setOf(State.Reserved), State.CancelledBeforeBirth)

    /** Close-before-start consumes the external identity and cancels an unstarted reservation. */
    fun retireOwner(kind: Kind, logicalId: String) = synchronized(lock) {
        require(kind in OWNER_KINDS && validId(logicalId, 256))
        val key = kind to logicalId
        if (!usedOwners.containsKey(key)) {
            requireCapacityLocked(1)
            usedOwners[key] = null
            revision++
            closeIfFullLocked()
        }
        val ticket = usedOwners[key]
        if (ticket != null) {
            val current = entries[ticket.id]
            if (current?.state == State.Reserved) {
                entries[ticket.id] = current.copy(state = State.CancelledBeforeBirth)
                revision++
            }
        }
    }

    fun state(ticket: Ticket): State? = synchronized(lock) {
        entries[ticket.id]?.takeIf { it.ticket == ticket }?.state
    }

    /** Private attachment to the original Entry; never changes global state/capabilities. */
    fun bindTailscaleStore(ticket: Ticket, birthNonce: String = ""): AndroidTailscaleStoreCustody = synchronized(lock) {
        val entry = checkNotNull(entries[ticket.id])
        check(entry.ticket == ticket && ticket.kind in OWNER_KINDS)
        entry.store?.also { check(it.birthNonce == birthNonce) } ?: AndroidTailscaleStoreCustody(this, ticket, birthNonce).also {
            entries[ticket.id] = entry.copy(store = it)
            revision++
        }
    }

    internal fun scopedChanged(ticket: Ticket) = synchronized(lock) {
        check(entries[ticket.id]?.ticket == ticket)
        revision++
    }

    internal fun canRetainRuntimeWriter(
        ticket: Ticket, birthNonce: String, incarnation: String, tag: String, stateDirectory: String, taildropDirectory: String,
        statePaths: RuntimeTailscaleStatePaths,
    ): Boolean {
        val bytes = runtimeWriterBytes(incarnation, tag, stateDirectory, taildropDirectory, statePaths)
        return synchronized(lock) { runtimeWriterAdmissionLocked(ticket, birthNonce, bytes) != null }
    }

    internal fun retainRuntimeWriter(
        ticket: Ticket, birthNonce: String, scope: RuntimeTailscaleWriterScope, statePaths: RuntimeTailscaleStatePaths,
    ): Boolean {
        val bytes = runtimeWriterBytes(scope.incarnation, scope.tag, scope.stateDirectory, scope.taildropDirectory, statePaths)
        return synchronized(lock) {
            val entry = runtimeWriterAdmissionLocked(ticket, birthNonce, bytes) ?: return@synchronized false
            if (entry.runtimeWriters.containsKey(scope.runNonce) ||
                entry.runtimeWriters.values.any {
                    it.scope.incarnation == scope.incarnation && it.scope.resourceSequence == scope.resourceSequence
                }) return@synchronized false
            val original = RuntimeWriterHistory(scope, statePaths, RuntimeWriterOutcome.Held)
            entries[ticket.id] = entry.copy(
                runtimeWriters = entry.runtimeWriters + (scope.runNonce to original),
                runtimeWriterBytes = entry.runtimeWriterBytes + bytes,
            )
            revision++
            true
        }
    }

    /** Retained by the original bound Entry even after the main attempt has stopped or been fenced. */
    internal fun settleRuntimeWriter(
        ticket: Ticket, birthNonce: String, scope: RuntimeTailscaleWriterScope, acquired: Boolean,
    ): Boolean = synchronized(lock) {
        val entry = runtimeMainEntryLocked(ticket, birthNonce) ?: return@synchronized false
        val original = entry.runtimeWriters[scope.runNonce] ?: return@synchronized false
        if (original.scope != scope || original.outcome != RuntimeWriterOutcome.Held) return@synchronized false
        val outcome = if (acquired) RuntimeWriterOutcome.ClosedConfirmed else RuntimeWriterOutcome.NoAcquisition
        entries[ticket.id] = entry.copy(runtimeWriters = entry.runtimeWriters + (scope.runNonce to original.copy(outcome = outcome)))
        revision++
        true
    }

    internal fun runtimeWriterHistory(
        ticket: Ticket, birthNonce: String, scope: RuntimeTailscaleWriterScope,
    ): RuntimeWriterHistory? = synchronized(lock) {
        runtimeWriterHistoryLocked(ticket, birthNonce, scope)
    }

    internal fun terminalRuntimeWriterHistory(
        ticketId: String, runId: String, birthNonce: String, scope: RuntimeTailscaleWriterScope,
    ): RuntimeWriterHistory? = synchronized(lock) {
        val ticket = entries[ticketId]?.ticket?.takeIf { it.logicalId == runId } ?: return@synchronized null
        runtimeWriterHistoryLocked(ticket, birthNonce, scope)?.takeIf { it.outcome != RuntimeWriterOutcome.Held }
    }

    internal fun acknowledgeRuntimeWriter(
        ticketId: String, runId: String, birthNonce: String, scope: RuntimeTailscaleWriterScope,
    ): Boolean = synchronized(lock) {
        val ticket = entries[ticketId]?.ticket?.takeIf { it.logicalId == runId } ?: return@synchronized false
        val entry = runtimeMainEntryLocked(ticket, birthNonce) ?: return@synchronized false
        val original = entry.runtimeWriters[scope.runNonce] ?: return@synchronized false
        if (original.scope != scope || original.outcome != RuntimeWriterOutcome.ClosedConfirmed) return@synchronized false
        if (!original.acknowledged) {
            entries[ticketId] = entry.copy(
                runtimeWriters = entry.runtimeWriters + (scope.runNonce to original.copy(acknowledged = true)),
            )
            revision++
        }
        true
    }

    /** An authenticated ABORTED_UNAPPLIED receipt covers all releases for this candidate. */
    internal fun acknowledgeAbortedRuntimeWriters(
        ticketId: String, runId: String, birthNonce: String, incarnation: String, digest: String,
        committedRunNonces: Set<String> = emptySet(),
    ): Boolean = synchronized(lock) {
        val ticket = entries[ticketId]?.ticket?.takeIf { it.logicalId == runId } ?: return@synchronized false
        val entry = runtimeMainEntryLocked(ticket, birthNonce) ?: return@synchronized false
        val settled = entry.runtimeWriters.values.filter {
            !it.acknowledged && it.scope.incarnation == incarnation && it.scope.configDigest == digest &&
                it.scope.runNonce !in committedRunNonces
        }
        if (settled.any { it.outcome == RuntimeWriterOutcome.Held }) return@synchronized false
        if (settled.isNotEmpty()) {
            entries[ticketId] = entry.copy(runtimeWriters = entry.runtimeWriters +
                settled.associate { it.scope.runNonce to it.copy(acknowledged = true) })
            revision++
        }
        true
    }

    internal fun runtimeWriterHistory(ticket: Ticket, birthNonce: String): List<RuntimeWriterHistory> = synchronized(lock) {
        runtimeMainEntryLocked(ticket, birthNonce)?.runtimeWriters?.values.orEmpty().toList()
    }

    internal fun hasHeldRuntimeWriter(ticket: Ticket, birthNonce: String): Boolean = synchronized(lock) {
        runtimeMainEntryLocked(ticket, birthNonce)?.runtimeWriters?.values?.any { it.outcome == RuntimeWriterOutcome.Held } == true
    }

    internal fun runtimeWriterSlots(ticket: Ticket, birthNonce: String): Int = synchronized(lock) {
        runtimeMainEntryLocked(ticket, birthNonce)?.let { runtimeWriterSlots(it) } ?: 0
    }

    private fun runtimeMainEntryLocked(ticket: Ticket, birthNonce: String): Entry? =
        entries[ticket.id]?.takeIf { it.ticket === ticket && ticket.kind == Kind.Main && it.store?.birthNonce == birthNonce }

    private fun runtimeWriterSlots(entry: Entry): Int =
        (AndroidTailscaleStoreCustody.MAX_RUNS - entry.runtimeWriters.values.count { !it.acknowledged }).coerceAtLeast(0)

    private fun runtimeWriterAdmissionLocked(ticket: Ticket, birthNonce: String, bytes: Int): Entry? =
        runtimeMainEntryLocked(ticket, birthNonce)?.takeIf {
            it.state == State.BirthEntered && fenceId == null && !capacityClosed && entries.values.none { row -> row.targetAction != null } &&
                runtimeWriterSlots(it) > 0 && bytes <= MAX_SCOPED_BYTES - scopedBytesLocked()
        }

    /** Reserve the same worst-case wire size before the Core assigns a nonce, sequence or generation. */
    private fun runtimeWriterBytes(
        incarnation: String, tag: String, stateDirectory: String, taildropDirectory: String, statePaths: RuntimeTailscaleStatePaths,
    ): Int {
        val digest = "0".repeat(64)
        val largestScope = RuntimeTailscaleWriterScope(incarnation, -1L, -1L, digest, digest, tag, stateDirectory, taildropDirectory)
        return JSONObject().put("scope", largestScope.json()).put("outcome", RuntimeWriterOutcome.ClosedConfirmed.name)
            .put("stateFiles", JSONArray(statePaths.files))
            .toString().toByteArray(Charsets.UTF_8).size
    }

    private fun runtimeWriterHistoryLocked(ticket: Ticket, birthNonce: String, scope: RuntimeTailscaleWriterScope): RuntimeWriterHistory? =
        runtimeMainEntryLocked(ticket, birthNonce)?.runtimeWriters?.get(scope.runNonce)?.takeIf { it.scope == scope }

    private fun scopedBytesLocked() = entries.values.sumOf { it.scopedBytes + it.runtimeWriterBytes }

    /** A bounded attachment may stay Unknown; existing owner/census records are never evicted. */
    internal fun admitScopedBytes(ticket: Ticket, bytes: Int): Boolean = synchronized(lock) {
        val entry = checkNotNull(entries[ticket.id])
        check(entry.ticket == ticket)
        val total = bytes.toLong() + (entry.warm?.bytes ?: 0)
        if (bytes < 0 || total > MAX_SCOPED_BYTES - scopedBytesLocked() + entry.scopedBytes) return@synchronized false
        entries[ticket.id] = entry.copy(scopedBytes = total.toInt())
        true
    }

    fun attachValidation(ticket: Ticket, scope: AndroidTailscaleValidationScope) = synchronized(lock) {
        val entry = checkNotNull(entries[ticket.id])
        check(entry.ticket == ticket && ticket.kind == Kind.CheckConfig && entry.state == State.BirthEntered)
        check(entry.validation == null)
        val bytes = scope.wire().toString().toByteArray(Charsets.UTF_8).size
        if (bytes <= AndroidTailscaleStoreCustody.MAX_BYTES && admitScopedBytes(ticket, bytes)) entries[ticket.id] = checkNotNull(entries[ticket.id]).copy(validation = scope)
        revision++
    }

    fun linkControl(ticket: Ticket, parent: Ticket?) = synchronized(lock) {
        val entry = checkNotNull(entries[ticket.id])
        check(entry.ticket == ticket && ticket.kind in CONTROL_KINDS && entry.state == State.Reserved)
        val original = parent?.takeIf { it.kind == Kind.Main && entries[it.id]?.ticket == it }
        entries[ticket.id] = entry.copy(parent = original)
        revision++
    }

    fun observeTailscaleOwner(kind: Kind, logicalId: String): JSONObject? = synchronized(lock) {
        usedOwners[kind to logicalId]?.let { entries[it.id]?.store?.wire() }
    }

    fun readTailscaleOwner(binding: JSONObject): JSONObject? = synchronized(lock) {
        originalStoreLocked(binding)?.wire()
    }

    fun beginTailscaleClose(binding: JSONObject, requestId: String) = synchronized(lock) {
        require(validId(requestId, 128))
        val store = originalStoreLocked(binding) ?: throw AdmissionClosed("nativeRetirementUnknown")
        val entry = checkNotNull(entries[store.ticket.id])
        check(entry.scopedCloseRequest == null || entry.scopedCloseRequest == requestId) { "nativeRetirementUnknown" }
        entries[store.ticket.id] = entry.copy(scopedCloseRequest = requestId)
        revision++
    }

    private fun originalStoreLocked(binding: JSONObject): AndroidTailscaleStoreCustody? {
        if (binding.optString("processNonce") != processNonce) return null
        val store = entries[binding.optString("nativeTicketId")]?.store ?: return null
        return store.takeIf { it.matches(binding) }
    }

    /** No JNI/FS/await while held. The reservation itself remains in this exact Entry. */
    fun tailscaleTargetAction(binding: JSONObject, stateFile: String, actionId: String, operation: String): JSONObject = synchronized(lock) {
        require(validId(actionId, 128))
        val store = originalStoreLocked(binding) ?: throw AdmissionClosed("nativeRetirementUnknown")
        check(store.containsOriginalFile(stateFile)) { "nativeRetirementUnknown" }
        val owner = checkNotNull(entries[store.ticket.id])
        check(owner.warm == null) { "nativeRetirementUnknown" } // Warm has its own exact terminal/revocation path.
        val key = store.ticket.id to actionId
        if (operation == "finish") {
            val original = runtimeActions[key]
            check(original?.stateFile == stateFile) { "nativeRetirementUnknown" }
            if (!checkNotNull(original).released) {
                check(owner.targetAction == (actionId to stateFile)) { "nativeRetirementUnknown" }
                runtimeActions[key] = original.copy(released = true)
                entries[store.ticket.id] = owner.copy(targetAction = null)
                revision++
            }
            // An exact replay never touches a newer targetAction reservation.
            return@synchronized JSONObject().put("released", true).put("processNonce", processNonce)
                .put("nativeTicketId", store.ticket.id).put("actionRequestId", actionId).put("stateFile", stateFile)
        }
        check(operation == "query" || operation == "begin")
        check(entries.values.none { it.targetAction != null }) { "nativeRetirementUnknown" }
        val rows = targetRowsLocked(stateFile)
        val result = JSONObject().put("processNonce", processNonce).put("revision", revision)
            .put("actionRequestId", actionId).put("stateFile", stateFile).put("entries", rows)
        check(result.toString().toByteArray(Charsets.UTF_8).size <= AndroidTailscaleStoreCustody.MAX_BYTES) { "nativeRetirementUnknown" }
        if (operation == "begin") {
            check(!runtimeActions.containsKey(key)) { "nativeRetirementUnknown" }
            requireCapacityLocked(1) // Reserve the future release receipt before granting custody.
            runtimeActions[key] = RuntimeAction(stateFile, false)
            entries[store.ticket.id] = owner.copy(targetAction = actionId to stateFile)
            revision++
            result.put("revision", revision)
            closeIfFullLocked()
        }
        result
    }

    private fun targetRowsLocked(stateFile: String): JSONArray {
        val rows = JSONArray()
        var rowBytes = 0
        for (entry in entries.values) {
            val related = when {
                entry.state == State.CancelledBeforeBirth -> false
                entry.ticket.kind == Kind.CheckConfig -> if (entry.state == State.ValidationCleanupUnknown) entry.validation?.related(stateFile) else null
                entry.ticket.kind in CONTROL_KINDS -> if (entry.state == State.Reserved || entry.state == State.BirthEntered) null
                    else entry.parent?.let { entries[it.id]?.store?.closedRelation(stateFile) }
                else -> entry.store?.closedRelation(stateFile)
            }
            check(related != null) { "nativeRetirementUnknown" }
            val row = JSONObject().put("nativeTicketId", entry.ticket.id).put("producerKind", entry.ticket.kind.name)
                .put("logicalInstanceId", entry.ticket.logicalId).put("globalState", entry.state.name).put("related", related)
            entry.store?.let { row.put("store", it.wire()) }
            entry.validation?.let { row.put("validation", it.wire()) }
            if (entry.state != State.CancelledBeforeBirth) entry.parent?.let { row.put("parentNativeTicketId", it.id) }
            rowBytes += row.toString().toByteArray(Charsets.UTF_8).size
            check(rowBytes <= AndroidTailscaleStoreCustody.MAX_BYTES) { "nativeRetirementUnknown" }
            rows.put(row)
        }
        return rows
    }

    fun validationOwner(ticket: Ticket): JSONObject? = synchronized(lock) {
        val original = entries[ticket.id]?.takeIf { it.ticket == ticket && ticket.kind == Kind.CheckConfig && it.state == State.ValidationCleanupUnknown } ?: return@synchronized null
        original.validation?.let { scope -> JSONObject().put("contractVersion", "polaris-android-validation-custody-v1")
            .put("processNonce", processNonce).put("nativeTicketId", ticket.id).put("validation", scope.wire()) }
    }

    private fun validationBindingLocked(binding: JSONObject): Entry {
        check(binding.keys().asSequence().toSet() == setOf("contractVersion", "processNonce", "nativeTicketId", "validation"))
        check(binding.getString("contractVersion") == "polaris-android-validation-custody-v1" && binding.getString("processNonce") == processNonce)
        val original = checkNotNull(entries[binding.getString("nativeTicketId")])
        check(original.ticket.kind == Kind.CheckConfig && original.state == State.ValidationCleanupUnknown)
        check(sameJson(checkNotNull(original.validation).wire(), binding.getJSONObject("validation")))
        return original
    }

    private fun warmOwnerLocked(tuple: JSONObject): Entry {
        val binding = tuple.getJSONObject("validation")
        validationBindingLocked(binding)
        val ticket = checkNotNull(usedOwners[Kind.Login to tuple.getString("logicalInstanceId")])
        val owner = checkNotNull(entries[ticket.id]); val warm = checkNotNull(owner.warm)
        check(sameJson(warm.tuple, tuple) && owner.ticket == ticket)
        return owner
    }

    fun warmTicket(tuple: JSONObject): Ticket = synchronized(lock) { warmOwnerLocked(tuple).ticket }

    fun beginWarm(tuple: JSONObject): JSONObject = synchronized(lock) {
        check(tuple.keys().asSequence().toSet() == setOf("contractVersion", "validation", "stateFile", "actionRequestId", "logicalInstanceId"))
        check(tuple.getString("contractVersion") == "polaris-android-ts-cold-warm-v1")
        val id = tuple.getString("logicalInstanceId"); val action = tuple.getString("actionRequestId"); val file = tuple.getString("stateFile")
        require(validId(id, 256) && validId(action, 128))
        if (usedOwners.containsKey(Kind.Login to id)) return@synchronized warmWireLocked(warmOwnerLocked(tuple))
        val original = validationBindingLocked(tuple.getJSONObject("validation"))
        check(checkNotNull(original.validation).selectsWarm(file)) { "nativeRetirementUnknown" }
        check(entries.values.none { it.targetAction != null })
        val rows = targetRowsLocked(file)
        check(rows.toString().toByteArray(Charsets.UTF_8).size <= AndroidTailscaleStoreCustody.MAX_BYTES)
        val bytes = tuple.toString().toByteArray(Charsets.UTF_8).size
        check(bytes <= AndroidTailscaleStoreCustody.MAX_BYTES && bytes <= MAX_SCOPED_BYTES - scopedBytesLocked())
        requireCapacityLocked(3)
        val ticket = reserve(Kind.Login, id, owner = true)
        val warm = Warm(JSONObject(tuple.toString()), bytes)
        entries[ticket.id] = checkNotNull(entries[ticket.id]).copy(warm = warm, targetAction = action to file, scopedBytes = bytes)
        revision++
        warmWireLocked(checkNotNull(entries[ticket.id]))
    }

    fun beginWarmClose(tuple: JSONObject, requestId: String) = synchronized(lock) {
        require(validId(requestId, 128))
        val owner = warmOwnerLocked(tuple)
        check(owner.scopedCloseRequest == null || owner.scopedCloseRequest == requestId)
        entries[owner.ticket.id] = owner.copy(scopedCloseRequest = requestId)
        revision++
    }

    fun readWarm(tuple: JSONObject): JSONObject = synchronized(lock) { warmWireLocked(warmOwnerLocked(tuple)) }

    private fun warmWireLocked(owner: Entry): JSONObject {
        val warm = checkNotNull(owner.warm)
        val file = warm.tuple.getString("stateFile"); val action = warm.tuple.getString("actionRequestId")
        val held = owner.targetAction == (action to file) && !warm.finished
        val child = warm.child?.let { entries[it.id] }
        val result = JSONObject().put("tuple", JSONObject(warm.tuple.toString())).put("nativeTicketId", owner.ticket.id).put("globalState", owner.state.name)
            .put("held", held).put("claimed", warm.claimed).put("childRegistrationOpen", warm.registrationOpen)
            .put("childNativeTicketId", child?.ticket?.id ?: "").put("childGlobalState", child?.state?.name ?: "")
        owner.store?.let { store ->
            val runtime = store.wire()
            if (result.toString().toByteArray(Charsets.UTF_8).size + runtime.toString().toByteArray(Charsets.UTF_8).size < AndroidTailscaleStoreCustody.MAX_BYTES) result.put("runtime", runtime)
        }
        if (held && owner.store?.closedRelation(file) == true) {
            val _ = runCatching {
                val family = JSONObject().put("processNonce", processNonce).put("revision", revision).put("actionRequestId", action)
                    .put("stateFile", file).put("entries", targetRowsLocked(file))
                check(result.toString().toByteArray(Charsets.UTF_8).size + family.toString().toByteArray(Charsets.UTF_8).size < AndroidTailscaleStoreCustody.MAX_BYTES)
                result.put("family", family)
            }
        }
        check(result.toString().toByteArray(Charsets.UTF_8).size <= AndroidTailscaleStoreCustody.MAX_BYTES)
        return result
    }

    fun finishWarm(tuple: JSONObject): JSONObject = synchronized(lock) {
        check(tuple.keys().asSequence().toSet() == setOf("contractVersion", "validation", "stateFile", "actionRequestId", "logicalInstanceId"))
        check(tuple.getString("contractVersion") == "polaris-android-ts-cold-warm-v1")
        validationBindingLocked(tuple.getJSONObject("validation"))
        val action = tuple.getString("actionRequestId"); val file = tuple.getString("stateFile"); val id = tuple.getString("logicalInstanceId")
        require(validId(action, 128) && validId(id, 256))
        if (usedOwners[Kind.Login to id] == null) {
            // A cancelled original intent consumes this ID before a late begin can reserve it.
            // At permanent capacity the original birth gate is already irreversibly shut.
            if (!usedOwners.containsKey(Kind.Login to id) && !capacityClosed) retireOwner(Kind.Login, id)
            return@synchronized JSONObject().put("released", true).put("processNonce", processNonce).put("nativeTicketId", "")
                .put("actionRequestId", action).put("stateFile", file).put("beforeBirth", true)
        }
        val owner = warmOwnerLocked(tuple); val warm = checkNotNull(owner.warm)
        if (!warm.finished) {
            check(owner.targetAction == (action to file))
            val child = warm.child?.let { checkNotNull(entries[it.id]) }
            val beforeBirth = owner.state in setOf(State.Reserved, State.CancelledBeforeBirth) && !warm.registrationOpen &&
                (child == null || child.state in setOf(State.Reserved, State.CancelledBeforeBirth))
            if (beforeBirth) {
                cancelBeforeBirth(owner.ticket)
                child?.let { cancelBeforeBirth(it.ticket) }
            } else {
                check(owner.store?.closedRelation(file) == true && child != null &&
                    child.state in setOf(State.CancelledBeforeBirth, State.ValidationCleanupUnknown)) { "nativeRetirementUnknown" }
                targetRowsLocked(file) // All original related writers; no ordinary Close substitution.
            }
            warm.finished = true
            entries[owner.ticket.id] = checkNotNull(entries[owner.ticket.id]).copy(targetAction = null)
            revision++
        }
        JSONObject().put("released", true).put("processNonce", processNonce).put("nativeTicketId", owner.ticket.id)
            .put("actionRequestId", action).put("stateFile", file).put("beforeBirth", false)
    }

    fun metadataUsage(): MetadataUsage = synchronized(lock) {
        MetadataUsage(entries.size, usedOwners.size, maxMetadataRecords, capacityClosed, runtimeActions.size)
    }

    fun admissionRejection(): AdmissionClosed = synchronized(lock) {
        if (capacityClosed) CapacityClosed() else AdmissionClosed()
    }

    /** Capacity is a permanent admission failure, never a drain fence or terminal resource fact. */
    private fun requireCapacityLocked(additional: Int) {
        if (capacityClosed || additional > maxMetadataRecords - entries.size - usedOwners.size - runtimeActions.size) {
            closeCapacityLocked()
            throw CapacityClosed()
        }
    }

    private fun closeIfFullLocked() {
        if (entries.size + usedOwners.size + runtimeActions.size == maxMetadataRecords) closeCapacityLocked()
    }

    private fun closeCapacityLocked() {
        if (!capacityClosed) { capacityClosed = true; revision++ }
    }

    /** Only an exact native close that returned successfully may call this. */
    fun closedExact(ticket: Ticket): Boolean {
        require(ticket.kind in OWNER_KINDS)
        return settle(ticket, setOf(State.BirthEntered), State.ClosedExact)
    }

    /** A control operation returns only after its own work has left native code. */
    fun completeOperation(ticket: Ticket): Boolean {
        require(ticket.kind in CONTROL_KINDS)
        return settle(ticket, setOf(State.Reserved, State.BirthEntered), State.Completed)
    }

    fun unknown(ticket: Ticket): Boolean = settle(ticket, setOf(State.Reserved, State.BirthEntered), State.Unknown)

    /** Android's legacy checkConfig call does not consume the typed Go disposal contract. */
    fun validationCleanupUnknown(ticket: Ticket): Boolean {
        require(ticket.kind == Kind.CheckConfig)
        return settle(ticket, setOf(State.BirthEntered), State.ValidationCleanupUnknown)
    }

    private fun settle(ticket: Ticket, from: Set<State>, to: State): Boolean = synchronized(lock) {
        val current = entries[ticket.id] ?: return@synchronized false
        if (current.ticket != ticket || current.state !in from) return@synchronized false
        entries[ticket.id] = current.copy(state = to)
        revision++
        true
    }

    /** Sealing is permanent. Repeating the same fence is idempotent; a second fence is rejected. */
    fun seal(id: String): AndroidDrainReceipt = synchronized(lock) {
        require(validId(id, 128)) { "invalid native fence ID" }
        val existing = fenceId
        check(existing == null || existing == id) { "a different native fence already sealed this process" }
        if (existing == null) {
            fenceId = id
            captured = entries.values.filter {
                it.state !in TERMINAL || it.state == State.Unknown || it.state == State.ValidationCleanupUnknown
            }.map { it.ticket.id }
            revision++
            sealedRevision = revision
        }
        receiptLocked(id)
    }

    fun receipt(id: String): AndroidDrainReceipt = synchronized(lock) {
        check(fenceId == id) { "native fence was not sealed with this ID" }
        receiptLocked(id)
    }

    private fun receiptLocked(id: String) = AndroidDrainReceipt(
        AndroidNativeCoverage.PROTOCOL_VERSION,
        coveredProducers.sorted(),
        coveredProducers == AndroidNativeCoverage.requiredProducers,
        processNonce, id, bootstrap, sealedRevision, revision,
        captured.size,
        captured.map { ticket -> checkNotNull(entries[ticket]) },
    )

    companion object {
        // A record budget, not a byte estimate. IDs are bounded; each owner uses
        // two records, each validation/control one, and an unseen close one.
        const val DEFAULT_MAX_METADATA_RECORDS = 16_384
        internal const val MAX_SCOPED_BYTES = 8 * AndroidTailscaleStoreCustody.MAX_BYTES
        const val CAPACITY_CODE = "ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED"
        const val CAPACITY_MESSAGE = "本次运行的生命周期记录已满，请完全关闭并重新启动应用后重试。"
        // Every producer uses UUID, hex, or a sanitized ASCII file stem. An explicit
        // shared alphabet avoids JVM/Rust Unicode whitespace and surrogate differences.
        private fun validId(value: String, maxUtf16Units: Int): Boolean =
            value.isNotEmpty() && value.length <= maxUtf16Units && value.all {
                it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it in "._:-"
            }
        private val OWNER_KINDS = setOf(Kind.Main, Kind.Login, Kind.Speedtest)
        private val CONTROL_KINDS = setOf(Kind.TargetlessStop, Kind.TargetlessReload)
        private val TERMINAL = setOf(State.CancelledBeforeBirth, State.ClosedExact, State.Completed,
            State.Unknown, State.ValidationCleanupUnknown)
    }
}

/** An explicit rejection cause for internal callbacks; arbitrary native text carries no code. */
internal data class AndroidNativeFailure(val message: String, val code: String? = null) {
    companion object {
        fun from(error: Throwable, fallback: String): AndroidNativeFailure =
            if (error is AndroidNativeAdmission.CapacityClosed) capacity() else AndroidNativeFailure(fallback)
        fun capacity() = AndroidNativeFailure(AndroidNativeAdmission.CAPACITY_MESSAGE, AndroidNativeAdmission.CAPACITY_CODE)
    }
}

/** One ledger for the entire Android process, including cold always-on Service starts. */
internal object AndroidNativeAdmissionGate {
    private const val REQUIRED_MARKER = "mesh-route-state.required"
    // Operational ownership can end even when its historical native proof remains Unknown.
    val ledger = AndroidNativeAdmission(transientOwnersIdle = {
        TransientLoginHost.isIdleForProcessExit() && TransientSpeedtestHost.isIdleForProcessExit()
    })

    fun bootstrap(context: Context) {
        val marker = File(AndroidRuntimePaths.configRoot(context), REQUIRED_MARKER)
        val proof = try {
            Os.stat(marker.path)
            RequiredMarkerProof.PresentOrUnknown
        } catch (error: ErrnoException) {
            if (error.errno == OsConstants.ENOENT) RequiredMarkerProof.Absent
            else RequiredMarkerProof.PresentOrUnknown
        } catch (_: Throwable) {
            RequiredMarkerProof.PresentOrUnknown
        }
        ledger.bootstrap(proof)
    }
}

/** Private native-call history in its original Entry, not a second owner registry. */
internal class AndroidTailscaleStoreCustody internal constructor(
    private val ledger: AndroidNativeAdmission,
    val ticket: AndroidNativeAdmission.Ticket,
    val birthNonce: String,
) {
    internal data class Scope(val tag: String, val directory: String, val file: String) {
        fun json() = JSONObject().put("tag", tag).put("stateDirectory", directory).put("stateFile", file)
    }
    internal data class Run(val nonce: String, val digest: String, val scopes: List<Scope>) {
        fun json() = JSONObject().put("runNonce", nonce).put("configDigest", digest)
            .put("scopes", JSONArray(scopes.map { it.json() }))
    }
    private var runs = emptyList<Run>()
    private var currentDigest = ""
    private var currentStartRunNonces: List<String>? = null
    private var payload = ""
    private var unknown = false
    private var terminal = false
    private var nativeTerminalComplete = false
    private var nativeCensusComplete = false
    private var runtimeStateFiles = emptySet<String>()

    /** Captures both sides of this exact call even when JNI throws. No capture error replaces it. */
    fun <T> invoke(config: String, export: () -> String, startupReceipt: (T) -> String? = { null }, action: () -> T): T {
        fun coldExport(requireTerminal: Boolean): String {
            val runtimeHistory = ledger.runtimeWriterHistory(ticket, birthNonce)
            return projectColdExport(export(), runtimeHistory, requireTerminal)
        }
        val digest = digest(config)
        val before = runCatching { parseRuns(coldExport(requireTerminal = false)) }.getOrNull()
        val original = synchronized(this) {
            if (before == null || !sameRuns(before, runs) || terminal) unknown = true
            runs
        }
        var returned = false
        var receipt: String? = null
        try {
            return action().also {
                receipt = startupReceipt(it)
                returned = true
            }
        }
        finally {
            val raw = runCatching { coldExport(requireTerminal = returned) }.getOrNull()
            val after = raw?.let { runCatching { parseRuns(it) }.getOrNull() }
            val originalNonces = original.mapTo(mutableSetOf()) { it.nonce }
            val typed = receipt
            val added = when {
                !returned -> null
                typed == null -> after?.filter { it.nonce !in originalNonces }
                    ?.takeIf { it.size == 1 && it.single().digest == digest }
                else -> runCatching { parseStartupCohort(typed, digest) }.getOrNull()
            }
            val next = added?.let { original + it }?.takeIf { candidate ->
                after != null && added.none { it.nonce in originalNonces } && sameRuns(after, candidate)
            }
            val group = if (typed != null) next?.drop(original.size)?.map { it.nonce } else null
            val admitted = raw != null && raw.toByteArray(Charsets.UTF_8).size <= MAX_BYTES &&
                snapshotBytes(raw, next ?: original, if (returned) digest else synchronized(this) { currentDigest }, group, false)
                    ?.let { ledger.admitScopedBytes(ticket, it) } == true
            synchronized(this) {
                if (!returned || next == null || !admitted) unknown = true
                if (next != null && admitted) runs = next
                if (returned) currentDigest = digest
                currentStartRunNonces = group.takeUnless { unknown }
                if (admitted) payload = checkNotNull(raw)
            }
            ledger.scopedChanged(ticket)
        }
    }

    /** Call after the original closeService, before closeServer/handle clear and after pending Start joins. */
    fun closed(export: () -> String) {
        val runtimeHistory = ledger.runtimeWriterHistory(ticket, birthNonce)
        val raw = runCatching { projectColdExport(export(), runtimeHistory, requireTerminal = true) }.getOrNull()
        val parsed = raw?.let { runCatching { parseRuns(it) }.getOrNull() }
        val nativeComplete = raw?.let { runCatching { terminalComplete(it) }.getOrDefault(false) } == true
        val censusComplete = raw?.let { runCatching { censusComplete(it) }.getOrDefault(false) } == true
        val (originalRuns, digest, group) = synchronized(this) { Triple(runs, currentDigest, currentStartRunNonces) }
        val admitted = raw != null && raw.toByteArray(Charsets.UTF_8).size <= MAX_BYTES &&
            snapshotBytes(raw, originalRuns, digest, group, true)?.let { ledger.admitScopedBytes(ticket, it) } == true
        synchronized(this) {
            if (parsed == null || runs.isEmpty() || !sameRuns(parsed, runs)) unknown = true
            if (admitted) payload = checkNotNull(raw)
            else unknown = true
            terminal = true
            nativeTerminalComplete = nativeComplete
            nativeCensusComplete = censusComplete
            runtimeStateFiles = runtimeHistory.filter { it.outcome == AndroidNativeAdmission.RuntimeWriterOutcome.ClosedConfirmed }
                .flatMap { it.statePaths.files }.toSet()
        }
        ledger.scopedChanged(ticket)
    }

    @Synchronized fun wire(): JSONObject = wireValue(runs, currentDigest, payload, currentStartRunNonces, unknown, terminal)

    @Synchronized fun hasConfirmedCurrentStart(): Boolean = !unknown && !terminal && currentStartRunNonces != null

    @Synchronized fun startupParentNonce(): String? = currentStartRunNonces?.lastOrNull()

    @Synchronized fun startupChildren(): List<Run> {
        val children = currentStartRunNonces?.dropLast(1) ?: return emptyList()
        return runs.filter { it.nonce in children }
    }

    private fun wireValue(originalRuns: List<Run>, digest: String, raw: String, group: List<String>?,
                          historyUnknown: Boolean, closed: Boolean): JSONObject = JSONObject()
        .put("contractVersion", "polaris-android-ts-store-custody-v1")
        .put("producerKind", ticket.kind.name).put("processNonce", ledger.processNonce)
        .put("nativeTicketId", ticket.id).put("logicalInstanceId", ticket.logicalId)
        .put("mainBirthNonce", birthNonce).put("actualConfigDigest", digest)
        .put("originalObservedRuns", JSONArray(originalRuns.map { it.json() }))
        .put("historyUnknown", historyUnknown).put("terminal", closed).put("storeRetirement", raw)
        .also { if (group != null) it.put("currentStartRunNonces", JSONArray(group)) }

    private fun snapshotBytes(raw: String, originalRuns: List<Run>, digest: String, group: List<String>?, closed: Boolean): Int? {
        val historyBytes = JSONArray(originalRuns.map { it.json() }).toString().toByteArray(Charsets.UTF_8).size
        // Check both parts before composing an envelope; JSON escaping is included in the exact final bound.
        if (historyBytes > MAX_BYTES || raw.toByteArray(Charsets.UTF_8).size > MAX_BYTES - historyBytes) return null
        val bytes = wireValue(originalRuns, digest, raw, group, false, closed).toString().toByteArray(Charsets.UTF_8).size
        return bytes.takeIf { it <= MAX_BYTES }
    }

    @Synchronized fun matches(binding: JSONObject): Boolean = runCatching {
        binding.getString("contractVersion") == "polaris-android-ts-store-custody-v1" &&
            binding.getString("processNonce") == ledger.processNonce && binding.getString("producerKind") == ticket.kind.name &&
            binding.getString("nativeTicketId") == ticket.id && binding.getString("logicalInstanceId") == ticket.logicalId &&
            binding.getString("mainBirthNonce") == birthNonce && binding.getString("actualConfigDigest") == currentDigest &&
            sameJson(binding.opt("currentStartRunNonces"), currentStartRunNonces?.let { JSONArray(it) }) &&
            sameRuns(observedRuns(binding.getJSONArray("originalObservedRuns")), runs)
    }.getOrDefault(false)

    @Synchronized fun containsOriginalFile(file: String): Boolean = runs.any { run -> run.scopes.any { it.file == file } }

    @Synchronized fun closedRelation(file: String): Boolean? {
        if (unknown || !terminal || runs.isEmpty() || !hex64(currentDigest)) return null
        if (!nativeCensusComplete) return null
        // Legacy v1 has only whole-configuration membership and cannot authorize a warm file.
        if (file in runtimeStateFiles) return null
        if (!containsOriginalFile(file)) return false
        return if (nativeTerminalComplete) true else null
    }

    companion object {
        const val MAX_BYTES = 1_048_576
        internal const val MAX_RUNS = 256
        internal val KNOWN_WRITERS = setOf("SealedDrained", "NoStoreConstruction")
        fun digest(config: String): String = MessageDigest.getInstance("SHA-256")
            .digest(config.toByteArray(Charsets.UTF_8)).joinToString("") { "%02x".format(it) }
        fun hex64(value: String): Boolean = value.matches(Regex("[0-9a-f]{64}"))
        private fun sameRuns(left: List<Run>, right: List<Run>): Boolean =
            left.size == right.size && left.associateBy { it.nonce } == right.associateBy { it.nonce }
        private fun scopes(array: JSONArray): List<Scope> {
            check(array.length() <= 512)
            val result = (0 until array.length()).map { index ->
                val value = array.getJSONObject(index)
                Scope(value.getString("tag"), value.getString("stateDirectory"), value.getString("stateFile"))
            }
            check(result.all { it.tag.isNotEmpty() && it.directory.startsWith('/') && it.directory != "/" &&
                it.directory.split('/').drop(1).none { part -> part.isEmpty() || part == "." || part == ".." || '\u0000' in part } &&
                it.file == "${it.directory}/tailscaled.state" })
            check(result.map { it.tag }.toSet().size == result.size && result.map { it.file }.toSet().size == result.size)
            return result.sortedWith(compareBy({ it.tag }, { it.directory }, { it.file }))
        }
        private fun observedRuns(array: JSONArray): List<Run> = (0 until array.length()).map { index ->
            val value = array.getJSONObject(index)
            Run(value.getString("runNonce"), value.getString("configDigest"), scopes(value.getJSONArray("scopes")))
        }.also { check(it.map { run -> run.nonce }.toSet().size == it.size && it.all { run -> hex64(run.nonce) && hex64(run.digest) }) }
        private fun storeReceipt(raw: String): JSONObject {
            check(raw.toByteArray(Charsets.UTF_8).size <= MAX_BYTES)
            val root = JSONObject(raw)
            check(root.getString("contractVersion") == "polaris-ts-auth-writer-retirement-v1" && root.getString("globalCleanupEvidence") == "CleanupUnknown")
            check(root.getJSONArray("instances").length() <= MAX_RUNS)
            return root
        }

        private fun parseRun(instance: JSONObject): Run =
            Run(instance.getString("runNonce"), instance.getString("configDigest"), scopes(instance.getJSONArray("nodes")))
                .also { check(hex64(it.nonce) && hex64(it.digest)) }

        internal fun parseRuns(raw: String): List<Run> {
            val instances = storeReceipt(raw).getJSONArray("instances")
            return (0 until instances.length()).map { parseRun(instances.getJSONObject(it)) }
                .also { check(it.map { run -> run.nonce }.toSet().size == it.size) }
        }

        /** The exact Start return admits the new membership. The after-export alone cannot classify it. */
        private fun parseStartupCohort(raw: String, digest: String): List<Run> {
            check(raw.toByteArray(Charsets.UTF_8).size <= MAX_BYTES)
            val cohort = JSONObject(raw)
            check(cohort.keys().asSequence().toSet() == setOf("contractVersion", "censusComplete", "parent", "initialChildren"))
            check(cohort.get("contractVersion") == "polaris-ts-startup-cohort-v1" && cohort.get("censusComplete") == true)
            val parent = parseRun(cohort.getJSONObject("parent"))
            val children = cohort.getJSONArray("initialChildren")
            check(parent.digest == digest && children.length() < MAX_RUNS && (children.length() == 0 || parent.scopes.isEmpty()))
            val runs = (0 until children.length()).map { parseRun(children.getJSONObject(it)) }
            val childScopes = runs.map { it.scopes.single() }
            check(childScopes.map { it.tag }.toSet().size == childScopes.size &&
                childScopes.map { it.file }.toSet().size == childScopes.size)
            return (runs + parent).also { check(it.map { run -> run.nonce }.toSet().size == it.size) }
        }

        /** Prove the full original census before projecting exact child rows out of the cold v1 wire. */
        private fun projectColdExport(
            raw: String, history: List<AndroidNativeAdmission.RuntimeWriterHistory>, requireTerminal: Boolean,
        ): String {
            if (history.isEmpty()) return raw
            val envelope = storeReceipt(raw)
            val native = envelope.getJSONArray("instances")
            val original = history.associateBy { it.scope.runNonce }.toMutableMap()
            val cold = JSONArray()
            val seen = mutableSetOf<String>()
            for (index in 0 until native.length()) {
                val instance = native.getJSONObject(index)
                val nonce = instance.getString("runNonce")
                check(seen.add(nonce))
                val child = original.remove(nonce)
                if (child == null) cold.put(instance)
                else verifyRuntimeStore(child, instance, requireTerminal)
            }
            check(original.values.none {
                it.outcome == AndroidNativeAdmission.RuntimeWriterOutcome.ClosedConfirmed ||
                    requireTerminal && it.outcome == AndroidNativeAdmission.RuntimeWriterOutcome.Held
            })
            return envelope.put("instances", cold).toString()
        }

        private fun verifyRuntimeStore(
            child: AndroidNativeAdmission.RuntimeWriterHistory, instance: JSONObject, requireTerminal: Boolean,
        ) {
            check(instance.getString("configDigest") == child.scope.configDigest)
            val nodes = instance.getJSONArray("nodes")
            val terminal = instance.getString("terminal")
            val complete = instance.get("censusComplete") == true
            if (child.outcome == AndroidNativeAdmission.RuntimeWriterOutcome.NoAcquisition) {
                check(terminal == "NoStoreConstruction" && complete && nodes.length() == 0)
                return
            }
            val held = child.outcome == AndroidNativeAdmission.RuntimeWriterOutcome.Held
            if (held) {
                check(!requireTerminal)
                if (nodes.length() == 0) {
                    check(terminal == "Unknown" && !complete)
                    return
                }
            }
            val directory = child.statePaths.canonical
            check(scopes(nodes) == listOf(Scope(child.scope.tag, directory, "$directory/tailscaled.state")))
            if (!held) {
                check(complete && terminal in KNOWN_WRITERS &&
                    nodes.getJSONObject(0).getString("writerState") == terminal)
            }
        }
        /** Older AAR absence cannot create a receipt; ordinary operation still runs. */
        internal fun censusComplete(raw: String): Boolean {
            val instances = JSONObject(raw).getJSONArray("instances")
            return instances.length() > 0 && (0 until instances.length()).all { instances.getJSONObject(it).getBoolean("censusComplete") }
        }
        internal fun terminalComplete(raw: String): Boolean {
            val instances = JSONObject(raw).getJSONArray("instances")
            if (instances.length() == 0) return false
            for (index in 0 until instances.length()) {
                val instance = instances.getJSONObject(index)
                if (!instance.getBoolean("censusComplete") || instance.getString("terminal") !in KNOWN_WRITERS) return false
                val nodes = instance.getJSONArray("nodes")
                for (nodeIndex in 0 until nodes.length()) if (nodes.getJSONObject(nodeIndex).getString("writerState") !in KNOWN_WRITERS) return false
            }
            return true
        }
        fun noAuthConfig(config: String): Boolean = runCatching {
            val endpoints = JSONObject(config).getJSONArray("endpoints")
            (0 until endpoints.length()).all { index ->
                val endpoint = endpoints.getJSONObject(index)
                endpoint.optString("type") != "tailscale" || endpoint.optString("auth_key").isEmpty()
            }
        }.getOrDefault(false)
        fun export(server: Any): String = server.javaClass.getMethod("exportTailscaleStoreRetirement").invoke(server) as String
        internal fun canonicalScopes(array: JSONArray): List<Scope> = scopes(array)
    }
}

/** Both immutable getters belong only to this original native CheckConfig ticket. */
internal class AndroidTailscaleValidationScope private constructor(
    private val request: String, private val digest: String, private val membership: String, private val retirement: String,
    private val targets: List<AndroidTailscaleStoreCustody.Scope>, private val complete: Boolean, private val writersKnown: Boolean,
    private val validation: String, private val cleanup: String, private val noAuth: Boolean,
) {
    fun wire(): JSONObject = JSONObject().put("nativeContractVersion", "polaris-validation-v1").put("requestID", request).put("configDigest", digest)
        .put("validation", validation).put("cleanup", cleanup).put("membership", membership).put("storeRetirement", retirement)
    fun selectsWarm(file: String): Boolean = complete && writersKnown && validation == "Accepted" && noAuth && targets.any { it.file == file }
    fun related(file: String): Boolean? {
        if (validation == "Rejected" && cleanup == "NoConstruction") return false
        if (!complete) return null
        if (targets.none { it.file == file }) return false
        if (!writersKnown) return null
        return true
    }
    companion object {
        fun capture(request: String, config: String, result: Any): AndroidTailscaleValidationScope {
            fun get(name: String) = result.javaClass.getMethod(name).invoke(result) as String
            val digest = AndroidTailscaleStoreCustody.digest(config)
            check(get("getContractVersion") == "polaris-validation-v1" && get("getRequestID") == request && get("getConfigDigest") == digest)
            val validation = get("getValidation"); val cleanup = get("getCleanup")
            check(validation in setOf("Accepted", "Rejected", "InternalFailure") && cleanup in setOf("NoConstruction", "CleanupUnknown", "DisposedExact"))
            val member = get("getTailscaleStoreMembership")
            val retirement = get("getTailscaleStoreRetirement")
            check(member.toByteArray(Charsets.UTF_8).size <= AndroidTailscaleStoreCustody.MAX_BYTES)
            val document = JSONObject(member)
            check(document.keys().asSequence().toSet() == setOf("contractVersion", "requestID", "configDigest", "runNonce", "membershipState", "targets"))
            check(document.getString("contractVersion") == "polaris-ts-store-target-membership-v1" &&
                document.getString("requestID") == request && document.getString("configDigest") == digest)
            check(document.getString("membershipState") in setOf("Complete", "Unknown"))
            val nonce = document.getString("runNonce")
            val runs = AndroidTailscaleStoreCustody.parseRuns(retirement)
            val targets = AndroidTailscaleStoreCustody.canonicalScopes(document.getJSONArray("targets"))
            if (validation == "Rejected" && cleanup == "NoConstruction") {
                check(document.getString("membershipState") == "Unknown" && targets.isEmpty() &&
                    (nonce.isEmpty() || AndroidTailscaleStoreCustody.hex64(nonce))) { "nativeRetirementUnknown" }
            }
            val complete = get("getValidation") == "Accepted" && document.getString("membershipState") == "Complete" &&
                AndroidTailscaleStoreCustody.hex64(nonce) && runs.size == 1 && runs[0].nonce == nonce && runs[0].digest == digest &&
                runs[0].scopes == targets
            val writersKnown = runCatching { AndroidTailscaleStoreCustody.terminalComplete(retirement) }.getOrDefault(false)
            return AndroidTailscaleValidationScope(request, digest, member, retirement, targets, complete, writersKnown, validation, cleanup, AndroidTailscaleStoreCustody.noAuthConfig(config))
        }
    }
}
