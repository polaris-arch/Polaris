package io.polarisarch.platform.geometry;

import androidx.core.graphics.Insets;
import androidx.core.view.WindowInsetsCompat;

/** The window's system-bar and display-cutout insets, in native pixels. */
public final class ContentSafeInsets {
    private ContentSafeInsets() {}

    /** The host chooses the insets source and handles IME/resize separately. */
    public static Insets read(WindowInsetsCompat windowInsets) {
        return windowInsets.getInsets(
            WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout());
    }
}
