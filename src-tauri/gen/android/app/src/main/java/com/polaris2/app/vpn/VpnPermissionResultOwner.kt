package com.polaris2.app.vpn

/** Current permission result slot, used only on the Activity's existing UI thread.
 * Cancellation settles the client but reserves the platform slot until the matching result. */
internal class VpnPermissionResultOwner<Request : Any> {
    private class Flight<Request : Any>(val request: Request, var cancelled: Boolean = false)
    private var current: Flight<Request>? = null
    val pendingRequest: Request? get() = current?.request

    fun begin(request: Request) {
        check(current == null) { "VPN permission result already pending" }
        current = Flight(request)
    }

    fun abandon(request: Request) {
        if (current?.request === request) current = null
    }

    fun finish(request: Request): Boolean {
        val flight = current ?: return false
        if (flight.request !== request) return false
        current = null
        return !flight.cancelled
    }

    fun cancel(): Request? {
        val flight = current ?: return null
        if (flight.cancelled) return null
        flight.cancelled = true
        return flight.request
    }

    fun clearAfterDestroy() { current = null }
}
