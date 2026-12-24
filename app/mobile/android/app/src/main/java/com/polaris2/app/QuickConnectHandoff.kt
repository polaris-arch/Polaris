package com.polaris2.app

/** One-shot UI intent. The active renderer still owns readiness and the Connect action. */
internal class QuickConnectHandoff<Renderer : Any> {
    enum class Receipt { ConnectRequested }

    private var renderer: Renderer? = null
    private var pending: Receipt? = null
    private var closed = false

    @Synchronized
    fun bind(renderer: Renderer) {
        if (!closed) this.renderer = renderer
    }

    /** Record the accepted request first. A returned renderer can be nudged to ask again. */
    @Synchronized
    fun request(): Renderer? {
        if (closed) return null
        pending = Receipt.ConnectRequested
        return renderer
    }

    /** The current renderer asks after binding its listener. A retired renderer cannot consume it. */
    @Synchronized
    fun takeWhenReady(renderer: Renderer): Receipt? {
        if (this.renderer !== renderer) return null
        val result = pending
        pending = null
        return result
    }

    /** A replacement window retains only the accepted, undelivered intent. */
    @Synchronized
    fun unbind(renderer: Renderer) {
        if (this.renderer === renderer) this.renderer = null
    }

    @Synchronized
    fun close() {
        closed = true
        renderer = null
        pending = null
    }
}
