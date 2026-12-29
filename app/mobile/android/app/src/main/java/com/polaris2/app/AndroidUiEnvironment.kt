package com.polaris2.app

import android.app.KeyguardManager
import android.content.Context
import android.content.res.Configuration
import android.view.Surface
import android.view.Window
import androidx.core.view.WindowCompat

/** Values of the particular window Context, not a separate language or appearance preference. */
internal data class AndroidUiEnvironmentSnapshot(
    val resourceLanguageTags: List<String>,
    val fontScale: Float,
    val resourceDark: Boolean,
)

internal enum class AndroidPortraitBottomSide { Left, Right }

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
 * Platform facts and window chrome shared by Android hosts. No saved UI preferences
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

    // Use the full window, not the shorter surface above the keyboard. Unfolded
    // windows keep the rail even when their aspect is close to square.
    fun prefersSideNavigation(window: FoldWindow, density: Float, multiWindow: Boolean): Boolean {
        val width = window.bounds.width
        val height = window.bounds.height
        return (height > 0 && width.toLong() * 3 >= height.toLong() * 4) ||
            (!multiWindow && minOf(width, height) >= 600 * density)
    }

    /** Physical portrait bottom after the current landscape window's display rotation. */
    fun portraitBottomSide(window: FoldWindow, orientation: Int): AndroidPortraitBottomSide? {
        if (orientation != Configuration.ORIENTATION_LANDSCAPE) return null
        // Display rotation compensates the physical turn: 90 is a left turn.
        return when (window.rotation) {
            Surface.ROTATION_90 -> AndroidPortraitBottomSide.Right
            Surface.ROTATION_270 -> AndroidPortraitBottomSide.Left
            else -> null
        }
    }

    /** Apply the host's already-resolved theme; this never selects or saves one. */
    fun applySystemBarAppearance(window: Window, dark: Boolean) {
        val controller = WindowCompat.getInsetsController(window, window.decorView)
        // "Light appearance" means dark icons on a light surface, for both bars.
        controller.isAppearanceLightStatusBars = !dark
        controller.isAppearanceLightNavigationBars = !dark
    }

    /** Framework capability only. This does not authenticate or make a privacy decision. */
    fun screenLockSupport(context: Context): AndroidScreenLockSupport =
        AndroidScreenLockSupport.fromFramework(
            context.getSystemService(KeyguardManager::class.java)?.isDeviceSecure,
        )
}
