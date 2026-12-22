package com.polaris2.app

import io.polarisarch.platform.geometry.FoldViewportProjection
import io.polarisarch.platform.geometry.FoldViewportProjection.Rect
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FoldViewportTest {
  private val window = FoldWindow(FoldBounds(120, 280, 1120, 1280), displayId = 1, rotation = 0)
  private val landscapeView = FoldBounds(20, 40, 920, 880)

  @Test fun reportsEveryDistinctDividerInWebViewCoordinates() {
    val first = WindowFoldFeature(FoldBounds(260, 0, 284, 1000), FoldOrientation.VERTICAL, true, true, true)
    val second = WindowFoldFeature(FoldBounds(620, 0, 620, 1000), FoldOrientation.VERTICAL, true, false, true)
    val horizontal = WindowFoldFeature(FoldBounds(0, 420, 1000, 450), FoldOrientation.HORIZONTAL, true, true, true)

    val regions = FoldViewportSnapshot(window, listOf(first, second, horizontal, first))
      .regionsFor(window, landscapeView)

    assertEquals(listOf(
      FoldBounds(240, 0, 264, 840), FoldBounds(600, 0, 600, 840), FoldBounds(0, 380, 900, 410),
    ), regions.map { it.bounds })
    assertEquals(listOf("vertical", "vertical", "horizontal"), regions.map { it.orientation.wireValue })
    assertEquals(listOf("division", "division", "division"), regions.map { it.kind })
    assertEquals(listOf("full", "none", "full"), regions.map { it.occlusionType })
    assertTrue(regions.all { it.isSeparating })
    assertEquals(listOf(false, false, true), regions.map { it.isFlatHinge })
  }

  @Test fun clipsFullOcclusionsAndIgnoresOrdinaryFoldsAndDegenerateGeometry() {
    val occlusion = WindowFoldFeature(FoldBounds(-15, 180, 42, 240), FoldOrientation.VERTICAL, false, true, true)
    val crease = WindowFoldFeature(FoldBounds(510, 0, 510, 1000), FoldOrientation.VERTICAL, false, false, true)
    val line = crease.copy(isSeparating = true)
    val features = listOf(
      occlusion,
      crease,
      line.copy(bounds = FoldBounds(20, 0, 20, 1000)), // View boundary has no second pane.
      line.copy(bounds = FoldBounds(510, 300, 690, 300)), // Zero thickness on the wrong axis.
      line.copy(bounds = FoldBounds(510, 300, 510, 300)),
      line.copy(bounds = FoldBounds(930, 0, 930, 1000)),
      occlusion.copy(bounds = FoldBounds(55, 180, 54, 240)),
      occlusion.copy(bounds = FoldBounds(58, 180, 58, 240)),
    )

    val region = FoldViewportSnapshot(window, features).regionsFor(window, landscapeView).single()
    assertEquals(FoldBounds(0, 140, 22, 200), region.bounds)
    assertEquals("occlusion", region.kind)
    assertEquals("full", region.occlusionType)
    assertFalse(region.isSeparating)
    assertFalse(region.isFlatHinge)
  }

  @Test fun reprojectsTheSameWindowSnapshotAfterImeResize() {
    val vertical = WindowFoldFeature(FoldBounds(228, 0, 228, 1000), FoldOrientation.VERTICAL, true, false, false)
    val horizontal = WindowFoldFeature(FoldBounds(0, 690, 1000, 690), FoldOrientation.HORIZONTAL, true, false, false)
    val snapshot = FoldViewportSnapshot(window, listOf(vertical, horizontal))

    assertEquals(2, snapshot.regionsFor(window, landscapeView).size)
    val resized = FoldBounds(20, 58, 920, 640)
    assertEquals(FoldBounds(208, 0, 208, 582), snapshot.regionsFor(window, resized).single().bounds)
    val panned = FoldBounds(20, -80, 920, 640)
    assertEquals(FoldBounds(208, 80, 208, 720), snapshot.regionsFor(window, panned).single().bounds)
  }

  @Test fun replacesOldRotationSplitScreenAndExpandedReports() {
    val hinge = WindowFoldFeature(FoldBounds(320, 0, 344, 1000), FoldOrientation.VERTICAL, true, true, true)
    val snapshot = FoldViewportSnapshot(window, listOf(hinge))
    assertEquals(1, snapshot.regionsFor(window, landscapeView).size)

    val rotated = window.copy(rotation = 1)
    val split = window.copy(bounds = FoldBounds(760, 280, 1360, 1280))
    assertTrue(snapshot.regionsFor(rotated, landscapeView).isEmpty())
    assertTrue(snapshot.regionsFor(split, landscapeView).isEmpty())
    assertTrue(snapshot.regionsFor(window.copy(displayId = 2), landscapeView).isEmpty())

    val currentSplit = FoldViewportSnapshot(split, listOf(hinge))
    val resizedView = FoldBounds(20, 40, 560, 880)
    assertEquals(currentSplit.regionsFor(split, resizedView), currentSplit.regionsFor(split, landscapeView))
    assertTrue(currentSplit.regionsFor(split, FoldBounds(670, 0, 810, 300)).isEmpty())
    assertTrue(FoldViewportSnapshot(window, emptyList()).regionsFor(window, landscapeView).isEmpty())
  }

  @Test fun nativeSafeFrameUsesWindowInsetsAndOffsetWithoutSubtractingImeTwice() {
    val safe = FoldViewportProjection.safeFrameInSurface(
      Rect(0, 60, 380, 500), 10, 40, 380, 440,
    )
    assertEquals(listOf(0, 20, 370, 440), listOf(safe.left, safe.top, safe.right, safe.bottom))

    val noVisibleArea = FoldViewportProjection.safeFrameInSurface(
      Rect(0, 100, 400, 40), 10, 50, 380, 440,
    )
    assertEquals(noVisibleArea.top, noVisibleArea.bottom)
    assertFalse(noVisibleArea.hasArea())
  }

  @Test fun nativeObservabilityAndProductAreaChecksRemainSeparate() {
    val frame = Rect(0, 0, 100, 200)
    val atEdge = Rect(100, 5, 110, 90)
    assertTrue(FoldViewportProjection.touches(atEdge, frame))
    assertFalse(FoldViewportProjection.overlaps(atEdge, frame))

    // Android Rect.intersect's edge test keeps interior degenerate rectangles.
    // Preserve that native wire evidence so the strict decoder, not clipping, rejects it.
    val invalidOpaqueRegion = Rect(50, 4, 50, 160)
    assertTrue(FoldViewportProjection.overlaps(invalidOpaqueRegion, frame))
    assertFalse(FoldViewportProjection.intersection(invalidOpaqueRegion, frame).hasArea())
  }
}
