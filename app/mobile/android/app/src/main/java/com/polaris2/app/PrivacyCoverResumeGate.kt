package com.polaris2.app

/** One Activity owns the resume ticket and redraw callbacks. Only the renderer reads the ticket off-thread. */
internal class PrivacyCoverResumeGate {
    @Volatile var ticket = 0L
        private set
    private var resumed = false
    private var renderedViewport: Int? = null
    private val pendingDraws = ArrayDeque<Runnable>()

    fun begin() {
        finishPendingDraws()
        renderedViewport = null
        ticket++
        resumed = true
    }

    fun invalidate() {
        ticket++
        resumed = false
        renderedViewport = null
        finishPendingDraws()
    }

    fun acceptFrame(ticket: Long, rendered: Int, currentViewport: Int?): Boolean {
        if (!resumed || ticket != this.ticket || rendered != currentViewport) return false
        renderedViewport = rendered
        return true
    }

    fun finishAfterFrame(viewport: Int?, drawingFinished: Runnable) {
        if (!resumed || (viewport != null && renderedViewport == viewport)) drawingFinished.run()
        else pendingDraws.addLast(drawingFinished)
    }

    // Every framework callback must finish, including when its surface goes away
    // before the renderer can deliver that resume's first frame.
    fun finishPendingDraws() {
        while (pendingDraws.isNotEmpty()) pendingDraws.removeFirst().run()
    }
}
