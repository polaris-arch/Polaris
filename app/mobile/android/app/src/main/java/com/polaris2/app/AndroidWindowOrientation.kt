package com.polaris2.app

import android.app.Activity
import android.content.SharedPreferences
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.os.Build

/** The current window exposes only its existing orientation preference. */
internal interface ScreenOrientationHost {
    fun screenOrientation(enabled: Boolean?): Boolean
}

/** Framework-only owner; use the already-opened appearance preferences. */
internal class AndroidWindowOrientation(
    private val activity: Activity,
    private val preferences: SharedPreferences,
) {
    private val followScreenOrientation
        get() = preferences.getBoolean("followScreenOrientation", true)

    fun preference(enabled: Boolean?): Boolean {
        if (enabled == null || enabled == followScreenOrientation) return followScreenOrientation

        preferences.edit().putBoolean("followScreenOrientation", enabled).apply()
        applyConfiguration(activity.resources.configuration)
        return enabled
    }

    fun applyConfiguration(config: Configuration, multiWindow: Boolean = activity.isInMultiWindowMode) {
        // Multi-window and Android 16+ (target 36, sw600dp+) stay under system control.
        val adaptive = multiWindow || (Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA &&
            config.smallestScreenWidthDp >= 600)
        val request = if (adaptive || followScreenOrientation) ActivityInfo.SCREEN_ORIENTATION_USER
            else ActivityInfo.SCREEN_ORIENTATION_LOCKED
        if (activity.requestedOrientation != request) activity.requestedOrientation = request
    }
}
