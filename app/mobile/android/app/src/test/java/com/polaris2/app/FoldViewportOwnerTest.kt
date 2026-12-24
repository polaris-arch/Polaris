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

  @Test fun halfTurnReplacesPriorShapeEvenWhenBoundsStayTheSame() {
    val owner = FoldViewportOwner()
    owner.observe(window, listOf(first))
    val flipped = window.copy(rotation = 2)
    assertEquals(1, owner.regionsFor(window, view).size)
    assertTrue(owner.regionsFor(flipped, view).isEmpty())
    owner.observe(flipped, listOf(second))
    assertEquals(listOf(FoldBounds(600, 0, 600, 840)), owner.regionsFor(flipped, view).map { it.bounds })
  }

  @Test fun dualAndTripleFoldUseExistingExactRegionsInOrder() {
    val owner = FoldViewportOwner()
    owner.observe(window, listOf(first))
    assertEquals(listOf(FoldBounds(240, 0, 264, 840)), owner.regionsFor(window, view).map { it.bounds })
    owner.observe(window, listOf(first, second, first))
    val result = owner.regionsFor(window, view)
    assertEquals(listOf(FoldBounds(240, 0, 264, 840), FoldBounds(600, 0, 600, 840)), result.map { it.bounds })
    assertTrue(result.all { it.isSeparating })
    assertEquals(listOf(true, false), result.map { it.fullyOccluding })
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

  @Test fun trackerStopClearsLastShapeUntilItHasNewEvidence() {
    val owner = FoldViewportOwner()
    owner.observe(window, listOf(first))
    assertEquals(1, owner.regionsFor(window, view).size)
    owner.dropObservation()
    assertTrue(owner.regionsFor(window, view).isEmpty())
    owner.observe(window, listOf(first, second))
    assertEquals(2, owner.regionsFor(window, view).size)
  }

  @Test fun clipsRegionsToImeResizedSurfaceWithoutChangingWindowIdentity() {
    val owner = FoldViewportOwner()
    val landscape = window.copy(bounds = FoldBounds(120, 280, 1320, 880), rotation = 1)
    val shortSurface = FoldBounds(20, 40, 920, 340)
    owner.observe(landscape, listOf(first))
    assertEquals(listOf(FoldBounds(240, 0, 264, 300)), owner.regionsFor(landscape, shortSurface).map { it.bounds })
    assertEquals(listOf(FoldBounds(240, 0, 264, 560)), owner.regionsFor(landscape, view).map { it.bounds })
  }

  @Test fun portraitSplitUsesWindowBoundsAndYieldsToTheFoldEvenWithTheImeVisible() {
    val owner = FoldViewportOwner()
    val portrait = window.copy(bounds = FoldBounds(120, 280, 820, 1280))
    val shortSurface = FoldBounds(0, 0, 700, 410)
    owner.observe(portrait, emptyList())
    assertTrue(owner.regionsFor(portrait, shortSurface).isEmpty())
    assertTrue(owner.isPortraitSplit(portrait, multiWindow = true))
    assertFalse(owner.isPortraitSplit(portrait, multiWindow = false))

    val foldBelowSurface = WindowFoldFeature(FoldBounds(0, 490, 700, 510), FoldOrientation.HORIZONTAL,
      isSeparating = true, fullyOccluding = true, isFlat = false)
    owner.observe(portrait, listOf(foldBelowSurface))
    assertTrue(owner.regionsFor(portrait, shortSurface).isEmpty())
    assertFalse(owner.isPortraitSplit(portrait, multiWindow = true))

    val landscape = portrait.copy(bounds = FoldBounds(120, 280, 1120, 980), rotation = 1)
    assertFalse(owner.isPortraitSplit(landscape, multiWindow = true))
    owner.observe(landscape, emptyList())
    assertFalse(owner.isPortraitSplit(landscape, multiWindow = true))

    owner.observe(portrait, emptyList())
    assertTrue(owner.isPortraitSplit(portrait, multiWindow = true))
    owner.dropObservation()
    assertFalse(owner.isPortraitSplit(portrait, multiWindow = true))
  }

  @Test fun missingSurfaceOrWindowMetricsDoNotInventRegions() {
    val owner = FoldViewportOwner()
    owner.observe(window, listOf(first))
    val empty = FoldBounds(view.left, view.top, view.left, view.bottom)
    assertTrue(owner.regionsFor(window, empty).isEmpty())
    assertEquals(1, owner.regionsFor(window, view).size)
    val noMetrics = FoldWindow(FoldBounds(0, 0, 0, 0), null, null)
    assertTrue(owner.regionsFor(noMetrics, view).isEmpty())
    assertTrue(owner.regionsFor(window, view).isEmpty())
  }
}
