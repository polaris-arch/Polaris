package com.polaris2.app

/** Activity-local ownership of a launch curtain. All methods run on the UI thread.
 * A drawable receipt is for one installation, not merely for a renderer object. */
internal class AndroidLaunchCurtainOwner<R : Any> {
  class Generation<R : Any>(internal val renderer: R, internal val detach: () -> Unit)

  fun interface DrawableReceipt<R : Any> {
    fun complete(renderer: R): Boolean
  }

  private var current: Generation<R>? = null

  // The caller installs the new cover first, so retiring the previous cover leaves no gap.
  fun begin(renderer: R, detach: () -> Unit): Generation<R> {
    val previous = current
    val next = Generation(renderer, detach)
    current = next
    previous?.detach?.invoke()
    return next
  }

  // Binding a renderer does not acknowledge a drawable frame. Only hand the
  // completion receipt to the host's actual drawable-state callback.
  fun requestDrawable(generation: Generation<R>, renderer: R): DrawableReceipt<R>? {
    if (!isCurrent(generation, renderer)) return null
    return DrawableReceipt { drawnBy -> complete(generation, drawnBy) }
  }

  private fun isCurrent(generation: Generation<R>, renderer: R): Boolean =
    current === generation && generation.renderer === renderer

  private fun complete(generation: Generation<R>, renderer: R): Boolean {
    if (!isCurrent(generation, renderer)) return false
    current = null
    generation.detach()
    return true
  }

  fun revoke() {
    val previous = current
    current = null
    previous?.detach?.invoke()
  }
}
