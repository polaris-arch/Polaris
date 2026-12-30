package com.polaris2.app

import android.app.Activity
import android.app.UiModeManager
import android.hardware.display.DisplayManager
import android.os.Build
import android.view.View
import android.view.ViewTreeObserver
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.window.layout.FoldingFeature
import androidx.window.layout.WindowInfoTracker
import androidx.window.layout.WindowMetricsCalculator
import io.polarisarch.platform.geometry.ContentSafeInsets
import io.polarisarch.platform.geometry.FoldViewportProjection
import java.util.function.Consumer
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/** Reports the actual NativeActivity content surface. All host observations run on the UI thread. */
internal class AndroidNativeViewport(
    private val activity: Activity,
    val surface: View,
    private val scope: CoroutineScope,
    private val signal: () -> Unit,
) : DisplayManager.DisplayListener {
    private val decor = activity.window.decorView
    private val displayManager = activity.getSystemService(DisplayManager::class.java)
    private val fold = FoldViewportOwner()
    private val position = IntArray(2)
    private val beforeDraw = ViewTreeObserver.OnPreDrawListener { refresh(); true }
    private var observation: Job? = null
    private var observedWindow: FoldWindow? = null
    private var observationReady = false
    private var tabletop = false
    private var started = false
    private var allowBlur = false
    private var revision = 0
    // Use the system blur switch as an opt-out, even though Skia draws in one window.
    private val blurChanged = Consumer<Boolean> { enabled ->
        val highContrast = Build.VERSION.SDK_INT >= 34 &&
            (activity.getSystemService(UiModeManager::class.java)?.contrast ?: 0f) > 0f
        allowBlur = enabled && !highContrast
        refresh()
    }

    // A reader on the native loop receives one immutable publication.
    @Volatile var snapshot: IntArray = IntArray(0)
        private set

    fun revision(): Int? = snapshot.getOrNull(REVISION)

    fun surfaceRevision(width: Int, height: Int): Int? {
        val data = snapshot
        return data.getOrNull(REVISION)?.takeIf { data[1] == width && data[2] == height }
    }

    fun start() {
        if (started) return
        started = true
        decor.viewTreeObserver.addOnPreDrawListener(beforeDraw)
        displayManager?.registerDisplayListener(this, null)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            activity.windowManager.addCrossWindowBlurEnabledListener(blurChanged)
        }
        ViewCompat.requestApplyInsets(decor)
        refresh()
    }

    fun stop() {
        started = false
        if (decor.viewTreeObserver.isAlive) decor.viewTreeObserver.removeOnPreDrawListener(beforeDraw)
        displayManager?.unregisterDisplayListener(this)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            activity.windowManager.removeCrossWindowBlurEnabledListener(blurChanged)
        }
        invalidateGeometry()
    }

    fun invalidateGeometry() {
        observation?.cancel()
        observation = null
        observedWindow = null
        observationReady = false
        tabletop = false
        fold.dropObservation()
        publish(IntArray(0))
    }

    override fun onDisplayAdded(displayId: Int) = Unit
    override fun onDisplayRemoved(displayId: Int) = Unit
    override fun onDisplayChanged(displayId: Int) {
        if (decor.display?.displayId == displayId) refresh()
    }

    private fun windowFrame(): FoldWindow {
        val bounds = WindowMetricsCalculator.getOrCreate().computeCurrentWindowMetrics(activity).bounds
        val display = decor.display
        return FoldWindow(FoldBounds(bounds.left, bounds.top, bounds.right, bounds.bottom),
            display?.displayId, display?.rotation)
    }

    fun refresh() {
        if (!started) return
        val current = windowFrame()
        if (current != observedWindow) {
            observation?.cancel()
            observedWindow = current
            observationReady = false
            tabletop = false
            fold.dropObservation()
            publish(IntArray(0))
            observation = scope.launch {
                WindowInfoTracker.getOrCreate(activity).windowLayoutInfo(activity).collect { info ->
                    if (observedWindow != current || windowFrame() != current) return@collect
                    val folding = info.displayFeatures.filterIsInstance<FoldingFeature>()
                    tabletop = folding.any { it.isSeparating &&
                        it.orientation == FoldingFeature.Orientation.HORIZONTAL &&
                        it.state == FoldingFeature.State.HALF_OPENED }
                    val features = folding.mapNotNull { feature ->
                        val orientation = when (feature.orientation) {
                            FoldingFeature.Orientation.VERTICAL -> FoldOrientation.VERTICAL
                            FoldingFeature.Orientation.HORIZONTAL -> FoldOrientation.HORIZONTAL
                            else -> return@mapNotNull null
                        }
                        val bounds = feature.bounds
                        WindowFoldFeature(FoldBounds(bounds.left, bounds.top, bounds.right, bounds.bottom),
                            orientation, feature.isSeparating,
                            feature.occlusionType == FoldingFeature.OcclusionType.FULL,
                            feature.state == FoldingFeature.State.FLAT)
                    }
                    fold.observe(current, features)
                    observationReady = true
                    // A fold can change the usable panes without resizing the window.
                    // Only defer to pre-draw when the surface is waiting for layout.
                    if (surface.isLaidOut && !surface.isLayoutRequested && !decor.isLayoutRequested) {
                        publishFrame(current)
                    } else {
                        decor.postInvalidateOnAnimation()
                    }
                }
            }
        } else if (observationReady) {
            publishFrame(current)
        }
    }

    private fun publishFrame(current: FoldWindow) {
        val rootInsets = ViewCompat.getRootWindowInsets(decor)
        if (rootInsets == null || !surface.isAttachedToWindow || surface.width <= 0 || surface.height <= 0) {
            publish(IntArray(0))
            return
        }
        // NativeActivity's input-method proxy receives its own insets. Sampling here
        // preserves those listeners and projects adjustResize only once.
        val unconsumed = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
            WindowInsetsCompat.toWindowInsetsCompat(activity.windowManager.currentWindowMetrics.windowInsets)
        else rootInsets
        val avoid = Insets.max(ContentSafeInsets.read(unconsumed), rootInsets.getInsets(WindowInsetsCompat.Type.ime()))
        surface.getLocationInWindow(position)
        val (width, height) = surface.width to surface.height
        val (x, y) = position[0] to position[1]
        val regions = fold.regionsFor(current, FoldBounds(x, y, x + width, y + height))
        val safe = FoldViewportProjection.safeFrameInSurface(
            FoldViewportProjection.Rect(avoid.left, avoid.top,
                current.bounds.width - avoid.right, current.bounds.height - avoid.bottom),
            x, y, width, height,
        )
        val config = activity.resources.configuration
        val bottomSide = when (AndroidUiEnvironment.portraitBottomSide(current, config.orientation)) {
            AndroidPortraitBottomSide.Left -> -1
            AndroidPortraitBottomSide.Right -> 1
            null -> 0
        }
        val wire = IntArray(HEADER + STRIDE * regions.size)
        wire[0] = 1
        wire[1] = width
        wire[2] = height
        wire[3] = safe.left
        wire[4] = safe.top
        wire[5] = safe.right
        wire[6] = safe.bottom
        wire[7] = bottomSide
        wire[8] = AndroidUiEnvironment.fontScale(config).toBits()
        wire[9] = (if (AndroidUiEnvironment.isResourceDark(config.uiMode)) 1 else 0) or
            (if (tabletop) 2 else 0) or
            (if (rootInsets.isVisible(WindowInsetsCompat.Type.ime())) 4 else 0) or
            (if (fold.isPortraitSplit(current, activity.isInMultiWindowMode)) 8 else 0) or
            (if (allowBlur) 16 else 0) or
            // The IME can shorten the surface without turning the window.
            (if (current.bounds.width > current.bounds.height) 32 else 0) or
            (if (AndroidUiEnvironment.prefersSideNavigation(
                current, activity.resources.displayMetrics.density, activity.isInMultiWindowMode,
            )) 64 else 0)
        wire[10] = regions.size
        regions.forEachIndexed { index, region ->
            val field = HEADER + index * STRIDE
            wire[field] = (if (region.orientation == FoldOrientation.VERTICAL) 1 else 0) or
                (if (region.isSeparating) 2 else 0) or
                (if (region.fullyOccluding) 4 else 0) or
                (if (region.isFlatHinge) 8 else 0)
            wire[field + 1] = region.bounds.left
            wire[field + 2] = region.bounds.top
            wire[field + 3] = region.bounds.right
            wire[field + 4] = region.bounds.bottom
        }
        publish(wire)
    }

    private fun publish(data: IntArray) {
        if (data.isNotEmpty()) data[REVISION] = revision
        if (snapshot.contentEquals(data)) return
        if (data.isNotEmpty()) {
            revision = if (revision == Int.MAX_VALUE) 1 else revision + 1
            data[REVISION] = revision
        }
        snapshot = data
        signal()
    }

    private companion object {
        const val REVISION = 11
        const val HEADER = 12
        const val STRIDE = 5
    }
}
