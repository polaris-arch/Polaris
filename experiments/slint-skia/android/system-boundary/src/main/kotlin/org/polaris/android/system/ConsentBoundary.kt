package org.polaris.android.system

/** Process-local identity. An OS callback must be associated with the captured token,
 * never synthesized from an exported Intent, public request code, or a new Activity. */
class ConsentHost internal constructor()
class ConsentTicket internal constructor()

sealed interface ConsentRequest {
    data object HostNotResumed : ConsentRequest
    data object Busy : ConsentRequest
    data object AlreadyGranted : ConsentRequest
    data object Unavailable : ConsentRequest
    data class LaunchPrompt(val ticket: ConsentTicket) : ConsentRequest
}

enum class PromptResult { ACCEPTED, DENIED, CANCELLED }
enum class ConsentReceipt { GRANTED, DENIED, UNAVAILABLE, CANCELLED, STALE }

/**
 * Only correlates a foreground permission prompt. No durable store and no runtime
 * capability. A positive receipt never invokes or authorizes a tunnel command.
 *
 * The Activity-facing adapter must keep the ticket until the real OS result or
 * a definitive launch failure, including if the originating host is replaced.
 */
class ConsentBoundary {
    private var active: ConsentHost? = null
    private var resumed = false
    private data class Pending(val host: ConsentHost, val ticket: ConsentTicket, var cancelled: Boolean = false)
    private var pending: Pending? = null

    @Synchronized
    fun attach(): ConsentHost {
        pending?.cancelled = true
        resumed = false
        return ConsentHost().also { active = it }
    }

    @Synchronized
    fun setResumed(host: ConsentHost, value: Boolean) {
        if (active === host) resumed = value
    }

    @Synchronized
    fun detach(host: ConsentHost) {
        if (active !== host) return
        pending?.cancelled = true
        resumed = false
        active = null
    }

    @Synchronized
    fun request(host: ConsentHost, freshConsent: Consent): ConsentRequest {
        if (active !== host || !resumed) return ConsentRequest.HostNotResumed
        if (pending != null) return ConsentRequest.Busy
        return when (freshConsent) {
            Consent.GRANTED -> ConsentRequest.AlreadyGranted
            Consent.UNKNOWN -> ConsentRequest.Unavailable
            Consent.REQUIRED -> ConsentTicket().let { ticket ->
                pending = Pending(host, ticket)
                ConsentRequest.LaunchPrompt(ticket)
            }
        }
    }

    /** A user cancel tombstones this transaction until its underlying OS UI is settled. */
    @Synchronized
    fun cancel(ticket: ConsentTicket) {
        pending?.takeIf { it.ticket === ticket }?.cancelled = true
    }

    /**
     * Call only from a matched OS receipt or a definite prompt-launch failure.
     * Activity result can arrive before onResume. A permission re-read is required
     * even after RESULT_OK; it does not carry the user's previous network intent.
     */
    @Synchronized
    fun finish(ticket: ConsentTicket, result: PromptResult, freshConsent: Consent): ConsentReceipt {
        val current = pending ?: return ConsentReceipt.STALE
        if (current.ticket !== ticket) return ConsentReceipt.STALE
        pending = null
        if (current.cancelled || current.host !== active || result == PromptResult.CANCELLED) {
            return ConsentReceipt.CANCELLED
        }
        if (result != PromptResult.ACCEPTED) return ConsentReceipt.DENIED
        return when (freshConsent) {
            Consent.GRANTED -> ConsentReceipt.GRANTED
            Consent.REQUIRED -> ConsentReceipt.DENIED
            Consent.UNKNOWN -> ConsentReceipt.UNAVAILABLE
        }
    }
}
