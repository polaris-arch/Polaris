package com.polaris2.app

import io.polarisarch.platform.geometry.FoldViewportProjection
import io.polarisarch.platform.geometry.FoldViewportProjection.Rect

private fun FoldBounds.physical() = Rect(left, top, right, bottom)
private fun Rect.foldBounds() = FoldBounds(left, top, right, bottom)

internal data class FoldBounds(val left: Int, val top: Int, val right: Int, val bottom: Int) {
  val width get() = right - left
  val height get() = bottom - top
}

/** The Android window frame identifies the coordinates a tracker report belongs to. */
internal data class FoldWindow(val bounds: FoldBounds, val displayId: Int?, val rotation: Int?)

internal enum class FoldOrientation { HORIZONTAL, VERTICAL }

internal data class WindowFoldFeature(
  val bounds: FoldBounds,
  val orientation: FoldOrientation,
  val isSeparating: Boolean,
  val fullyOccluding: Boolean,
  val isFlat: Boolean,
)

internal data class SurfaceFoldRegion(
  val bounds: FoldBounds,
  val orientation: FoldOrientation,
  val isSeparating: Boolean,
  val fullyOccluding: Boolean,
  val isFlatHinge: Boolean,
)

internal data class FoldViewportSnapshot(val window: FoldWindow, val features: List<WindowFoldFeature>) {
  fun regionsFor(current: FoldWindow, view: FoldBounds): List<SurfaceFoldRegion> {
    if (window != current) return emptyList()
    val visible = FoldViewportProjection.intersection(
      view.physical(),
      Rect(0, 0, current.bounds.width, current.bounds.height),
    )
    if (!visible.hasArea()) return emptyList()
    return features.mapNotNull { it.inSurface(view, visible) }.distinct()
  }
}

/**
 * One activity's window-coordinate observations, independent of its renderer.
 * The window's main-thread callbacks own all reads and mutations.
 */
internal class FoldViewportOwner {
  private var snapshot: FoldViewportSnapshot? = null

  fun observe(window: FoldWindow, features: List<WindowFoldFeature>) {
    snapshot = FoldViewportSnapshot(window, features)
  }

  fun dropObservation() { snapshot = null }

  fun isPortraitSplit(current: FoldWindow, multiWindow: Boolean): Boolean {
    val observation = snapshot?.takeIf { it.window == current } ?: return false
    // The full window retains its aspect when the IME resizes the surface.
    // An observed fold takes precedence even if the resized surface clips it out.
    return multiWindow && current.bounds.width in 1..current.bounds.height &&
      observation.features.none { it.isSeparating || it.fullyOccluding }
  }

  fun regionsFor(current: FoldWindow, view: FoldBounds): List<SurfaceFoldRegion> {
    // Never revive a tracker report after a detour through a different window or rotation.
    if (snapshot?.window != current) snapshot = null
    return snapshot?.regionsFor(current, view).orEmpty()
  }
}

private fun WindowFoldFeature.inSurface(view: FoldBounds, visible: Rect): SurfaceFoldRegion? {
  if (!isSeparating && !fullyOccluding) return null

  val clipped = FoldViewportProjection.intersection(bounds.physical(), visible)
  val left = clipped.left
  val top = clipped.top
  val right = clipped.right
  val bottom = clipped.bottom
  val area = clipped.hasArea()
  val horizontal = orientation == FoldOrientation.HORIZONTAL
  val separatingLine = isSeparating && if (horizontal) {
    bounds.top == bounds.bottom && top == bottom && top > visible.top && top < visible.bottom && left < right
  } else {
    bounds.left == bounds.right && left == right && left > visible.left && left < visible.right && top < bottom
  }
  if (!area && !separatingLine) return null

  return SurfaceFoldRegion(
    clipped.relativeTo(view.left, view.top).foldBounds(),
    orientation,
    isSeparating,
    fullyOccluding,
    area && isSeparating && horizontal && fullyOccluding && isFlat,
  )
}
