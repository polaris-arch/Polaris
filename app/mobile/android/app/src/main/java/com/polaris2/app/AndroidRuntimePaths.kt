package com.polaris2.app

import android.content.Context
import java.io.File

/** The same internal Android config root used by the process-owned Rust runtime. */
internal object AndroidRuntimePaths {
    const val RUST_CONFIG_SUBDIR = "polaris"

    // This only derives a path. It never creates a second configuration store or opens a file.
    fun configRoot(context: Context): File = File(context.dataDir, RUST_CONFIG_SUBDIR)
}
