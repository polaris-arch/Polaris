package com.polaris2.app

/** Activity-local ownership of a launch curtain. All methods run on the UI thread.
 * A drawable receipt is for one installation, not merely for a renderer object. */
internal class AndroidLaunchCurtainOwner<R : Any> {
  class Generation<R : Any>(internal val renderer: R, internal val detach: () -> Unit)

  private var current: Generation<R>? = null

  // The caller installs the new cover first, so retiring the previous cover leaves no gap.
  fun begin(renderer: R, detach: () -> Unit): Generation<R> {
    val previous = current
    val next = Generation(renderer, detach)
    current = next
    previous?.detach?.invoke()
    return next
  }

  fun isCurrent(generation: Generation<R>, renderer: R): Boolean =
    current === generation && generation.renderer === renderer

  fun complete(generation: Generation<R>, renderer: R): Boolean {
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
