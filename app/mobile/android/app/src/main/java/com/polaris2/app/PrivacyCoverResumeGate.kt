package com.polaris2.app

/**
 * One Activity/window's frame handshake, confined to that window's UI thread.
 * The typed ticket belongs to this owner; the serial is only the existing Web bridge wire token.
 */
internal class PrivacyCoverResumeGate {
    internal class Ticket internal constructor(val legacySequence: Int)

    private var sequence = 0
    private var pending: Ticket? = null
    private var renderedViewport: Int? = null
    private val pendingDraws = ArrayDeque<Runnable>()

    val legacySequence: Int get() = sequence

    fun begin(): Ticket {
        finishPendingDraws()
        renderedViewport = null
        return Ticket(++sequence).also { pending = it }
    }

    fun invalidate() {
        sequence++
        pending = null
        renderedViewport = null
        finishPendingDraws()
    }

    fun admits(ticket: Ticket): Boolean = pending === ticket

    fun acceptFrame(rendered: Int, currentViewport: Int?): Boolean {
        if (rendered != currentViewport) return false
        renderedViewport = rendered
        return true
    }

    fun finishAfterFrame(viewport: Int?, drawingFinished: Runnable) {
        if (pending == null || (viewport != null && renderedViewport == viewport)) drawingFinished.run()
        else pendingDraws.addLast(drawingFinished)
    }

    // Every framework callback must finish, including when its surface goes away
    // before the renderer can deliver that resume's first frame.
    fun finishPendingDraws() {
        while (pendingDraws.isNotEmpty()) pendingDraws.removeFirst().run()
    }
}
