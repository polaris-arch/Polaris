package com.polaris2.app.vpn

/** Current permission result slot, used only on the Activity's existing UI thread.
 * Cancellation settles the client but reserves the platform slot until the matching result. */
internal class VpnPermissionResultOwner<Request : Any> {
    private class Flight<Request : Any>(val request: Request) {
        var cancelled = false
        var reportedGrant = false
    }
    private var current: Flight<Request>? = null
    val pendingRequest: Request? get() = current?.request
    val platformPromptOpen: Boolean get() = current?.reportedGrant == false

    fun begin(request: Request) {
        check(current == null) { "VPN permission result already pending" }
        current = Flight(request)
    }

    fun abandon(request: Request) {
        if (current?.request === request) current = null
    }

    fun finish(request: Request): Boolean {
        val flight = current ?: return false
        if (flight.request !== request || flight.reportedGrant) return false
        current = null
        return !flight.cancelled
    }

    /** A grant can wait for the replacement to render an unlocked frame. */
    fun recordGrantedResult(request: Request) {
        val flight = current ?: return
        if (flight.request !== request || flight.reportedGrant) return
        if (flight.cancelled) current = null else flight.reportedGrant = true
    }

    fun takeGrantedResult(): Request? {
        val flight = current?.takeIf { it.reportedGrant } ?: return null
        current = null
        return flight.request
    }

    fun cancel(): Request? {
        val flight = current ?: return null
        if (flight.cancelled) return null
        if (flight.reportedGrant) current = null else flight.cancelled = true
        return flight.request
    }

    fun clearAfterDestroy() { current = null }
}
