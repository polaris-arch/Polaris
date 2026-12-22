package com.polaris2.app

/** Repaint hint after the existing libbox setup completes. No runtime or VPN admission. */
internal interface LibboxReadyHost {
    fun notifyLibboxReady()
}
