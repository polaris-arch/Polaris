package com.polaris2.app

/** A Wi-Fi scene prompt on the active UI host. Reports OS permission only. */
internal interface WifiScenePermissionHost {
    fun requestWifiScenePermission(complete: (Boolean) -> Unit)
}
