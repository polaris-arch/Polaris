package com.polaris2.app.vpn

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class NativeApkSettingsResultsTest {
    @Test fun unrelatedResultsAreNotConsumedAndARegisteredResultRoutesOnlyOnce() {
        val results = NativeApkSettingsResults<Any>(NativeApkSettingsCodes())
        val request = Any()
        val seen = mutableListOf<Any>()
        var code = -1
        results.launch(request) { code = it }
        assertFalse(results.onActivityResult(39, seen::add))
        assertTrue(results.onActivityResult(code, seen::add))
        assertTrue(seen.isEmpty()) // Not left for Settings yet.
        results.onPause()
        assertTrue(results.onActivityResult(code, seen::add))
        assertTrue(results.onActivityResult(code, seen::add))
        assertEquals(1, seen.size)
        assertSame(request, seen.single())
    }

    @Test fun duplicateLaunchCannotStealTheExistingResult() {
        val results = NativeApkSettingsResults<Any>(NativeApkSettingsCodes())
        val request = Any()
        var code = -1
        results.launch(request) { code = it }
        assertThrows(IllegalStateException::class.java) {
            results.launch(Any()) { error("must not dispatch a duplicate") }
        }
        results.onPause()
        results.onActivityResult(code) { assertSame(request, it) }
    }

    @Test fun fallBackOrTimeoutDiscardsOldResultWithoutReusingItsCode() {
        val results = NativeApkSettingsResults<Any>(NativeApkSettingsCodes())
        val first = Any()
        val next = Any()
        val seen = mutableListOf<Any>()
        var firstCode = -1
        var nextCode = -1
        results.launch(first) { firstCode = it }
        results.discard(first)
        results.launch(next) { nextCode = it }
        results.onPause()
        assertNotEquals(firstCode, nextCode)
        assertTrue(results.onActivityResult(firstCode, seen::add))
        assertTrue(seen.isEmpty())
        results.discard(first) // A stale cleanup cannot discard next's pending result.
        assertTrue(results.onActivityResult(nextCode, seen::add))
        assertSame(next, seen.single())
    }

    @Test fun rotationAbandonsTheOldHostAndCannotReassignALateResult() {
        val codes = NativeApkSettingsCodes()
        val old = NativeApkSettingsResults<Any>(codes)
        var firstCode = -1
        old.launch(Any()) { firstCode = it }
        old.onPause()
        old.destroy()
        val replacement = NativeApkSettingsResults<Any>(codes)
        val request = Any()
        var nextCode = -1
        replacement.launch(request) { nextCode = it }
        replacement.onPause()
        old.onActivityResult(firstCode) { error("destroyed origin accepted result") }
        replacement.onActivityResult(firstCode) { error("new host accepted old result") }
        replacement.onActivityResult(nextCode) { assertSame(request, it) }
    }

    @Test fun restoringTheWatermarkDoesNotRestoreACallbackOrReuseItsCode() {
        val original = NativeApkSettingsCodes()
        val old = original.allocate()
        val recreated = NativeApkSettingsCodes()
        recreated.restoreWatermark(original.watermark())
        recreated.restoreWatermark(-8)
        assertNotEquals(old, recreated.allocate())
        recreated.restoreWatermark(Int.MAX_VALUE)
        assertNull(recreated.allocate()) // Exhaustion is closed, never reuse a code.
    }

    @Test fun thrownLaunchRemovesCallbackButAlwaysRetiresItsRequestCode() {
        val results = NativeApkSettingsResults<Any>(NativeApkSettingsCodes())
        var failedCode = -1
        assertThrows(IllegalStateException::class.java) {
            results.launch(Any()) {
                failedCode = it
                error("startActivityForResult failed")
            }
        }
        var nextCode = -1
        results.launch(Any()) { nextCode = it }
        results.onPause()
        assertNotEquals(failedCode, nextCode)
        results.onActivityResult(failedCode) { error("failed launch callback recovered") }
        var recovered = false
        results.onActivityResult(nextCode) { recovered = true }
        assertTrue(recovered)
    }
}
