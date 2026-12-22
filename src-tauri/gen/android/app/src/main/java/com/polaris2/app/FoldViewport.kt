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

internal enum class FoldOrientation(val wireValue: String) {
  HORIZONTAL("horizontal"), VERTICAL("vertical"),
}

internal data class WindowFoldFeature(
  val bounds: FoldBounds,
  val orientation: FoldOrientation,
  val isSeparating: Boolean,
  val fullyOccluding: Boolean,
  val isFlat: Boolean,
)

internal data class WebFoldRegion(
  val bounds: FoldBounds,
  val orientation: FoldOrientation,
  val isSeparating: Boolean,
  val fullyOccluding: Boolean,
  val isFlatHinge: Boolean,
) {
  val kind get() = if (isSeparating) "division" else "occlusion"
  val occlusionType get() = if (fullyOccluding) "full" else "none"
}

internal data class FoldViewportSnapshot(val window: FoldWindow, val features: List<WindowFoldFeature>) {
  fun regionsFor(current: FoldWindow, view: FoldBounds): List<WebFoldRegion> {
    if (window != current) return emptyList()
    val visible = FoldViewportProjection.intersection(
      view.physical(),
      Rect(0, 0, current.bounds.width, current.bounds.height),
    )
    if (!visible.hasArea()) return emptyList()
    return features.mapNotNull { it.inWebView(view, visible) }.distinct()
  }
}

private fun WindowFoldFeature.inWebView(view: FoldBounds, visible: Rect): WebFoldRegion? {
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

  return WebFoldRegion(
    clipped.relativeTo(view.left, view.top).foldBounds(),
    orientation,
    isSeparating,
    fullyOccluding,
    area && isSeparating && horizontal && fullyOccluding && isFlat,
  )
}
