package com.polaris2.app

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
    val visible = FoldBounds(
      maxOf(0, view.left), maxOf(0, view.top),
      minOf(current.bounds.width, view.right), minOf(current.bounds.height, view.bottom),
    )
    if (visible.width <= 0 || visible.height <= 0) return emptyList()
    return features.mapNotNull { it.inWebView(view, visible) }.distinct()
  }
}

private fun WindowFoldFeature.inWebView(view: FoldBounds, visible: FoldBounds): WebFoldRegion? {
  if (!isSeparating && !fullyOccluding) return null

  val left = maxOf(bounds.left, visible.left)
  val top = maxOf(bounds.top, visible.top)
  val right = minOf(bounds.right, visible.right)
  val bottom = minOf(bounds.bottom, visible.bottom)
  val area = left < right && top < bottom
  val horizontal = orientation == FoldOrientation.HORIZONTAL
  val separatingLine = isSeparating && if (horizontal) {
    bounds.top == bounds.bottom && top == bottom && top > visible.top && top < visible.bottom && left < right
  } else {
    bounds.left == bounds.right && left == right && left > visible.left && left < visible.right && top < bottom
  }
  if (!area && !separatingLine) return null

  return WebFoldRegion(
    FoldBounds(left - view.left, top - view.top, right - view.left, bottom - view.top),
    orientation,
    isSeparating,
    fullyOccluding,
    area && isSeparating && horizontal && fullyOccluding && isFlat,
  )
}
