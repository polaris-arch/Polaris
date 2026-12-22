package com.polaris2.app

import android.app.KeyguardManager
import android.content.Context
import android.content.res.Configuration

/** Values of the particular window Context, not a separate language or appearance preference. */
internal data class AndroidUiEnvironmentSnapshot(
    val resourceLanguageTags: List<String>,
    val fontScale: Float,
    val resourceDark: Boolean,
)

internal enum class AndroidScreenLockSupport(val legacySecure: Boolean) {
    Secured(true),
    Unsecured(false),
    Unknown(true);

    companion object {
        fun fromFramework(value: Boolean?): AndroidScreenLockSupport = when (value) {
            true -> Secured
            false -> Unsecured
            null -> Unknown
        }
    }
}

/**
 * Platform facts reusable by the official Android window hosts. No saved UI preferences
 * or display state live here. The caller supplies its current Context (not application
 * defaults), and Rust still resolves the app's selected content language.
 */
internal object AndroidUiEnvironment {
    fun snapshot(context: Context): AndroidUiEnvironmentSnapshot {
        val config = Configuration(context.resources.configuration)
        val locales = config.locales
        return AndroidUiEnvironmentSnapshot(
            resourceLanguageTags = (0 until locales.size()).mapNotNull { locales[it]?.toLanguageTag() },
            fontScale = fontScale(config),
            resourceDark = isResourceDark(config.uiMode),
        )
    }

    fun fontScale(config: Configuration): Float = config.fontScale

    fun isResourceDark(uiMode: Int): Boolean =
        uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES

    /** Framework capability only. This does not authenticate or make a privacy decision. */
    fun screenLockSupport(context: Context): AndroidScreenLockSupport =
        AndroidScreenLockSupport.fromFramework(
            context.getSystemService(KeyguardManager::class.java)?.isDeviceSecure,
        )
}
