package com.polaris2.app

import android.os.Build

/** The Android window owns the prompt and persistence; this policy owns neither. */
internal object LocalNetworkPermission {
    fun needsPermission(sdkInt: Int, granted: Boolean): Boolean =
        sdkInt >= Build.VERSION_CODES.CINNAMON_BUN && !granted

    fun notice(needed: Boolean, dismissed: Boolean, dismissing: Boolean): Notice {
        // Clear the dismissal on grant so a future revocation can make the notice visible again.
        val kept = needed && (dismissed || dismissing)
        return Notice(kept, needed && !kept)
    }

    internal class Notice(val dismissed: Boolean, private val showWhenIdle: Boolean) {
        fun isVisible(promptInFlight: Boolean): Boolean = showWhenIdle && !promptInFlight
    }
}
