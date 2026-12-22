package com.polaris2.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FoldViewportOwnerTest {
  private val window = FoldWindow(FoldBounds(120, 280, 1120, 1280), displayId = 1, rotation = 0)
  private val view = FoldBounds(20, 40, 920, 880)
  private val first = WindowFoldFeature(FoldBounds(260, 0, 284, 1000), FoldOrientation.VERTICAL, true, true, true)
  private val second = WindowFoldFeature(FoldBounds(620, 0, 620, 1000), FoldOrientation.VERTICAL, true, false, true)

  @Test fun sameDisplayBoundsPublishForHalfTurnButNotAgainOrFromOldDisplay() {
    val owner = FoldViewportOwner()
    assertTrue(owner.needsDisplayReport(displayId = 1, rotation = 0, changedDisplayId = 1))
    owner.markReported(window)
    assertFalse(owner.needsDisplayReport(displayId = 1, rotation = 0, changedDisplayId = 1))
    assertFalse(owner.needsDisplayReport(displayId = 1, rotation = 2, changedDisplayId = 9))
    assertTrue(owner.needsDisplayReport(displayId = 1, rotation = 2, changedDisplayId = 1))
    owner.markReported(window.copy(rotation = 2))
    assertFalse(owner.needsDisplayReport(displayId = 1, rotation = 2, changedDisplayId = 1))
    owner.markReported(window.copy(displayId = null, rotation = null))
    assertTrue(owner.needsDisplayReport(displayId = 1, rotation = 2, changedDisplayId = 1))
  }

  @Test fun dualAndTripleFoldUseExistingExactRegionsInOrder() {
    val owner = FoldViewportOwner()
    owner.observe(window, listOf(first))
    assertEquals(listOf(FoldBounds(240, 0, 264, 840)), owner.regionsFor(window, view).map { it.bounds })
    owner.observe(window, listOf(first, second, first))
    val result = owner.regionsFor(window, view)
    assertEquals(listOf(FoldBounds(240, 0, 264, 840), FoldBounds(600, 0, 600, 840)), result.map { it.bounds })
    assertEquals(listOf("division", "division"), result.map { it.kind })
    assertEquals(listOf("full", "none"), result.map { it.occlusionType })
  }

  @Test fun oldTrackerReportNeverReappearsAfterReturningToItsOriginalWindow() {
    val alternatives = listOf(
      window.copy(rotation = 2),
      window.copy(displayId = 9),
      window.copy(bounds = FoldBounds(760, 280, 1360, 1280)),
    )
    for (changed in alternatives) {
      val owner = FoldViewportOwner()
      owner.observe(window, listOf(first))
      assertEquals(1, owner.regionsFor(window, view).size)
      assertTrue(owner.regionsFor(changed, view).isEmpty())
      assertTrue(owner.regionsFor(window, view).isEmpty())
      owner.observe(window, listOf(first, second))
      assertEquals(2, owner.regionsFor(window, view).size)
    }
  }

  @Test fun rendererReplacementResetsOnlyDisplayReceiptAndTrackerStopRemovesGeometry() {
    val owner = FoldViewportOwner()
    owner.observe(window, listOf(first))
    owner.markReported(window)
    owner.resetReportedWindow()
    assertTrue(owner.needsDisplayReport(displayId = 1, rotation = 0, changedDisplayId = 1))
    assertEquals(1, owner.regionsFor(window, view).size)
    owner.markReported(window)
    owner.dropObservation()
    assertTrue(owner.regionsFor(window, view).isEmpty())
    assertFalse(owner.needsDisplayReport(displayId = 1, rotation = 0, changedDisplayId = 1))
  }

  @Test fun frameRetainsWindowAspectAndSurfaceBoundsAcrossImeResize() {
    val owner = FoldViewportOwner()
    val landscape = window.copy(bounds = FoldBounds(120, 280, 1320, 880), rotation = 1)
    val shortSurface = FoldBounds(20, 40, 920, 340)
    owner.observe(landscape, listOf(first))
    val frame = requireNotNull(owner.frameFor(landscape, shortSurface, multiWindow = true))
    assertEquals(landscape, frame.window)
    assertEquals(shortSurface, frame.surface)
    assertEquals(2.0, frame.windowAspectRatio)
    assertEquals(true, frame.multiWindow)
    assertEquals(listOf(FoldBounds(240, 0, 264, 300)), frame.regions.map { it.bounds })
    assertTrue(owner.needsDisplayReport(1, 1, 1))
    owner.markReported(frame.window)
    assertFalse(owner.needsDisplayReport(1, 1, 1))
  }

  @Test fun unpublishedOrOldWindowDoesNotReviveFeatureGeometry() {
    val owner = FoldViewportOwner()
    owner.observe(window, listOf(first))
    val empty = FoldBounds(view.left, view.top, view.left, view.bottom)
    assertEquals(null, owner.frameFor(window, empty, multiWindow = false))
    assertEquals(1, requireNotNull(owner.frameFor(window, view, multiWindow = false)).regions.size)
    val other = window.copy(rotation = 2)
    assertTrue(requireNotNull(owner.frameFor(other, view, multiWindow = false)).regions.isEmpty())
    assertTrue(requireNotNull(owner.frameFor(window, view, multiWindow = false)).regions.isEmpty())
    val noMetrics = FoldWindow(FoldBounds(0, 0, 0, 0), null, null)
    val frame = requireNotNull(owner.frameFor(noMetrics, view, multiWindow = false))
    assertEquals(null, frame.windowAspectRatio)
    assertTrue(frame.regions.isEmpty())
  }
}
