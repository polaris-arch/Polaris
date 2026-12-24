package com.polaris2.app.vpn

import java.util.concurrent.atomic.AtomicInteger

/**
 * Request codes 0x4000..0x7fff are reserved for the native APK settings host.
 * Never reuse a retired code in this process: Android can return after the
 * owner's fallback, expiry, destruction or a second foreground click.
 */
internal class NativeApkSettingsCodes {
    private val next = AtomicInteger(FIRST)

    fun allocate(): Int? {
        while (true) {
            val code = next.get()
            if (code > LAST) return null
            if (next.compareAndSet(code, code + 1)) return code
        }
    }

    fun watermark(): Int = next.get()

    fun restoreWatermark(savedNext: Int) {
        next.accumulateAndGet(savedNext.coerceIn(FIRST, LAST + 1), ::maxOf)
    }

    companion object {
        private const val FIRST = 0x4000
        private const val LAST = 0x7fff
        val process = NativeApkSettingsCodes()
        fun contains(code: Int) = code in FIRST..LAST
    }
}

/** Runs on the owning Activity thread; never exports an APK or interprets a result code. */
internal class NativeApkSettingsResults<R : Any>(private val codes: NativeApkSettingsCodes) {
    private class Pending<R>(val code: Int, val request: R, var leftHost: Boolean = false)
    private var pending: Pending<R>? = null
    private var destroyed = false

    /** Reserve before dispatch; retire the code even if dispatch throws. */
    fun launch(request: R, dispatch: (Int) -> Unit) {
        check(!destroyed && pending == null) { "APK settings already owned or unavailable" }
        val code = checkNotNull(codes.allocate()) { "APK settings result codes exhausted" }
        val record = Pending(code, request)
        pending = record
        try {
            dispatch(code)
        } catch (error: Exception) {
            if (pending === record) pending = null
            throw error
        }
    }

    fun onPause() {
        pending?.leftHost = true
    }

    fun discard(request: R) {
        if (pending?.request === request) pending = null
    }

    fun onActivityResult(code: Int, deliver: (R) -> Unit): Boolean {
        if (!NativeApkSettingsCodes.contains(code)) return false
        val record = pending
        // A restored or out-of-sequence callback cannot settle a click before
        // its own host has actually left for Settings.
        if (!destroyed && record?.code == code && record.leftHost) {
            pending = null
            deliver(record.request)
        }
        return true // Includes late results in the reserved range, never another feature's result.
    }

    fun destroy() {
        destroyed = true
        pending = null
    }
}
