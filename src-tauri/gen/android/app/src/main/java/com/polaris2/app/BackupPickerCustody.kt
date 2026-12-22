package com.polaris2.app

/**
 * One invocation owns the picker until its result (including optional display metadata)
 * is delivered. Called on the existing Activity result owner's main thread.
 */
internal class BackupPickerCustody {
    class Request(val reply: BackupPickerReply, val save: Boolean)
    private class Pending(val request: Request, var receiving: Boolean = false)
    private var pending: Pending? = null

    fun begin(reply: BackupPickerReply, save: Boolean): Request? {
        if (pending != null) return null
        return Request(reply, save).also { pending = Pending(it) }
    }

    /** Accept the first callback only, but keep its slot until the response is emitted. */
    fun claimResult(): Request? {
        val current = pending?.takeUnless { it.receiving } ?: return null
        current.receiving = true
        return current.request
    }

    /** Retire only this request, before calling back into the renderer. */
    fun retire(request: Request): Boolean {
        if (pending?.request !== request) return false
        pending = null
        return true
    }

    fun abandon(): Request? = pending?.request.also { pending = null }
}
