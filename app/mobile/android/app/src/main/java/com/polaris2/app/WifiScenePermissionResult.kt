package com.polaris2.app

/**
 * Owns only the existing Wi-Fi scene reply on its Activity's main thread.
 * The host owns foreground admission, the launcher, and the OS permission query.
 */
internal class WifiScenePermissionResult {
    private class Request(val reply: (Boolean) -> Unit)
    private var pending: Request? = null

    fun request(reply: (Boolean) -> Unit, readPermission: () -> Boolean, launch: () -> Unit) {
        if (pending != null) {
            reply(readPermission())
            return
        }

        val request = Request(reply)
        pending = request
        try {
            launch()
        } catch (_: IllegalStateException) {
            // Do not finish a replacement installed by a reentrant result delivery.
            if (pending === request) finish(false)
        }
    }

    fun finish(granted: Boolean) {
        val request = pending
        pending = null
        request?.reply?.invoke(granted)
    }
}
