package org.polaris.android.system

/**
 * Pure Android system ingress policy. Trusted platform adapters construct these values;
 * no arbitrary Intent extras, UI projection or timestamp grants authority.
 */
enum class Ingress { LAUNCHER, FOREGROUND_UI, TILE, WIDGET, NOTIFICATION, BOOT, ALWAYS_ON }

enum class Consent { GRANTED, REQUIRED, UNKNOWN }

enum class StartGate { ADMITTED, CONFIG_REQUIRED, BLOCKED_OR_UNKNOWN }

/** Issued by the existing owner from the correct source policy, not route name alone. */
data class StartAdmission(
    val manual: StartGate,
    val quick: StartGate,
    val boot: StartGate,
    val alwaysOn: StartGate,
) {
    internal fun forIngress(origin: Ingress): StartGate = when (origin) {
        Ingress.FOREGROUND_UI -> manual
        Ingress.TILE, Ingress.WIDGET -> quick
        Ingress.BOOT -> boot
        Ingress.ALWAYS_ON -> alwaysOn
        else -> StartGate.BLOCKED_OR_UNKNOWN
    }
}

enum class RoutingMode { SMART, DIRECT, GLOBAL }

data class AttemptKey(val processNonce: String, val runId: String, val birthNonce: String) {
    init {
        require(processNonce.isNotBlank() && runId.isNotBlank() && birthNonce.isNotBlank())
    }
}

sealed interface RuntimePhase {
    data object Unavailable : RuntimePhase
    data object Stopped : RuntimePhase
    data class Starting(val key: AttemptKey) : RuntimePhase
    data class Running(val key: AttemptKey) : RuntimePhase
    data class Stopping(val key: AttemptKey) : RuntimePhase
    data class CleanupUnknown(val key: AttemptKey) : RuntimePhase
}

/**
 * Read under the existing admission/attempt lock, not duplicated durable state.
 * [ownerRevision] must change for every authorization-relevant update, including a
 * stopped→running→stopped cycle, admission revocation, or restart-input update.
 * [ownerEpoch] is the issuing owner's process/session nonce, never an Android PID.
 */
data class OwnerEvidence(
    val ownerEpoch: String,
    val ownerRevision: Long,
    val phase: RuntimePhase,
    val consent: Consent,
    val start: StartAdmission,
) {
    init {
        require(ownerEpoch.isNotBlank() && ownerRevision >= 0)
        val key = when (phase) {
            is RuntimePhase.Starting -> phase.key
            is RuntimePhase.Running -> phase.key
            is RuntimePhase.Stopping -> phase.key
            is RuntimePhase.CleanupUnknown -> phase.key
            RuntimePhase.Stopped, RuntimePhase.Unavailable -> null
        }
        require(key == null || key.processNonce == ownerEpoch)
    }
}

sealed interface SystemAction {
    data object Connect : SystemAction
    // The target is captured in trusted native presentation state, not derived
    // from the latest snapshot after a stale notification/widget was tapped.
    data class Stop(val expected: AttemptKey) : SystemAction
    data class SetRouting(val mode: RoutingMode, val expected: AttemptKey) : SystemAction
}

enum class Rejection { UNSUPPORTED_INGRESS, NEEDS_SETUP, NEEDS_CONSENT, OWNER_BUSY, OWNER_UNAVAILABLE, STALE_TARGET }

sealed interface Decision {
    data object OpenUi : Decision
    data object OpenConsentHost : Decision
    data object AlreadySettled : Decision
    data class Refuse(val reason: Rejection) : Decision
    data class Authorize(val permit: OwnerPermit) : Decision
}

/**
 * A single-use proposal, not a worker or service handle. The real admission owner
 * must pass fresh evidence and consume/admit the resulting operation in one critical
 * section. Separate proposals cannot independently run a tunnel.
 */
class OwnerPermit internal constructor(
    private val expected: OwnerEvidence,
    private val operation: SystemAction,
) {
    private var spent = false

    @Synchronized
    fun claim(current: OwnerEvidence): SystemAction? {
        if (spent) return null
        spent = true
        return operation.takeIf { current == expected }
    }
}

class SystemBoundary {
    fun openUi(origin: Ingress): Decision = when (origin) {
        Ingress.BOOT, Ingress.ALWAYS_ON -> Decision.Refuse(Rejection.UNSUPPORTED_INGRESS)
        else -> Decision.OpenUi
    }

    /** Permission and runtime action are different input kinds. */
    fun openConsent(origin: Ingress): Decision = when (origin) {
        Ingress.FOREGROUND_UI, Ingress.TILE, Ingress.WIDGET -> Decision.OpenConsentHost
        else -> Decision.Refuse(Rejection.UNSUPPORTED_INGRESS)
    }

    fun action(origin: Ingress, request: SystemAction, evidence: OwnerEvidence): Decision {
        if (!allows(origin, request)) return Decision.Refuse(Rejection.UNSUPPORTED_INGRESS)
        val phase = evidence.phase
        return when (request) {
            SystemAction.Connect -> when (phase) {
                is RuntimePhase.Running -> Decision.AlreadySettled
                RuntimePhase.Stopped -> when (evidence.start.forIngress(origin)) {
                    StartGate.CONFIG_REQUIRED -> Decision.Refuse(Rejection.NEEDS_SETUP)
                    StartGate.BLOCKED_OR_UNKNOWN -> Decision.Refuse(Rejection.OWNER_UNAVAILABLE)
                    StartGate.ADMITTED -> when (evidence.consent) {
                        Consent.GRANTED -> authorize(request, evidence)
                        Consent.REQUIRED -> Decision.Refuse(Rejection.NEEDS_CONSENT)
                        Consent.UNKNOWN -> Decision.Refuse(Rejection.OWNER_UNAVAILABLE)
                    }
                }
                is RuntimePhase.Starting, is RuntimePhase.Stopping -> Decision.Refuse(Rejection.OWNER_BUSY)
                RuntimePhase.Unavailable, is RuntimePhase.CleanupUnknown -> Decision.Refuse(Rejection.OWNER_UNAVAILABLE)
            }
            is SystemAction.Stop -> when (phase) {
                is RuntimePhase.Starting -> authorizeTarget(request.expected, phase.key, request, evidence)
                is RuntimePhase.Running -> authorizeTarget(request.expected, phase.key, request, evidence)
                RuntimePhase.Stopped -> Decision.AlreadySettled
                is RuntimePhase.Stopping -> Decision.Refuse(Rejection.OWNER_BUSY)
                RuntimePhase.Unavailable, is RuntimePhase.CleanupUnknown -> Decision.Refuse(Rejection.OWNER_UNAVAILABLE)
            }
            is SystemAction.SetRouting -> when (phase) {
                is RuntimePhase.Running -> authorizeTarget(request.expected, phase.key, request, evidence)
                RuntimePhase.Stopped -> Decision.Refuse(Rejection.NEEDS_SETUP)
                is RuntimePhase.Starting, is RuntimePhase.Stopping -> Decision.Refuse(Rejection.OWNER_BUSY)
                RuntimePhase.Unavailable, is RuntimePhase.CleanupUnknown -> Decision.Refuse(Rejection.OWNER_UNAVAILABLE)
            }
        }
    }

    private fun allows(origin: Ingress, request: SystemAction): Boolean = when (origin) {
        Ingress.FOREGROUND_UI, Ingress.WIDGET -> true
        Ingress.TILE -> request == SystemAction.Connect || request is SystemAction.Stop
        Ingress.NOTIFICATION -> request is SystemAction.Stop
        Ingress.BOOT, Ingress.ALWAYS_ON -> request == SystemAction.Connect
        Ingress.LAUNCHER -> false
    }

    private fun authorizeTarget(
        expected: AttemptKey,
        actual: AttemptKey,
        request: SystemAction,
        evidence: OwnerEvidence,
    ): Decision = if (expected == actual) authorize(request, evidence) else Decision.Refuse(Rejection.STALE_TARGET)

    private fun authorize(request: SystemAction, evidence: OwnerEvidence) =
        Decision.Authorize(OwnerPermit(evidence, request))
}
