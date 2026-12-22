package com.polaris2.app

import android.content.Context
import android.util.Log

/** One read-only capability handed to the already loaded product Rust library. */
internal object AndroidUiProcessBootstrap {
    private const val TAG = "PolarisUiBootstrap"

    fun publish(context: Context) {
        // PolarisApplication has already initialized PolarisTls in polaris_lib.
        // This optional UI receipt is not a second runtime or a condition for legacy startup.
        try {
            if (!registerConfigRoot(AndroidRuntimePaths.configRoot(context).path)) {
                Log.d(TAG, "Native UI bootstrap config root was not recorded")
            }
        } catch (error: LinkageError) {
            Log.d(TAG, "Native UI bootstrap registration unavailable", error)
        } catch (error: RuntimeException) {
            Log.d(TAG, "Native UI bootstrap registration failed", error)
        }
    }

    @JvmStatic
    private external fun registerConfigRoot(path: String): Boolean
}
