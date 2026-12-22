package com.polaris2.app

import android.app.Activity
import android.view.View

/** Framework-only end of a back decision already made by the current UI. */
internal object AndroidRootBack {
    fun background(activity: Activity, source: View, currentSurface: View?) {
        if (source !== currentSurface || activity.isFinishing || activity.isDestroyed) return
        val sourceWindow = source.windowToken ?: return
        if (sourceWindow !== activity.window.peekDecorView()?.windowToken) return
        // Keep the task and its system services alive, rather than finishing the Activity.
        activity.moveTaskToBack(true)
    }
}
