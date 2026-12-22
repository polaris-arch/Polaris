package com.polaris2.app

/**
 * Permission preflight on the UI thread. The supplied window still owns the actual result.
 * Its OS reads, lifecycle check and eventual permission host are never retargeted.
 */
internal class WifiScenePermissionTransport<Window : Any>(
    private val readPermission: (Window) -> Boolean,
    private val isResumed: (Window) -> Boolean,
    private val onAlreadyGranted: () -> Unit,
) {
    fun request(origin: Window, reply: (Boolean) -> Unit) {
        val host = origin as? WifiScenePermissionHost
        if (readPermission(origin)) {
            onAlreadyGranted()
            reply(readPermission(origin))
        } else if (host == null || !isResumed(origin)) {
            reply(false)
        } else {
            host.requestWifiScenePermission(reply)
        }
    }
}
