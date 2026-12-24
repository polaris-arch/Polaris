package com.polaris2.app

import android.content.Context
import android.content.SharedPreferences

/** Same private file previously opened by MainActivity.getPreferences. */
internal object AndroidAppearancePreferences {
    private const val LEGACY_ACTIVITY_CLASS = "com.polaris2.app.MainActivity"

    fun open(context: Context): SharedPreferences =
        context.getSharedPreferences(legacyFileName(context.packageName), Context.MODE_PRIVATE)

    // Activity.getLocalClassName strips the installed package only when it
    // prefixes the component class, followed by a dot. Release and debug
    // both retain the full class name because their appIds differ from the namespace.
    fun legacyFileName(packageName: String): String =
        LEGACY_ACTIVITY_CLASS.removePrefix("$packageName.")
}
