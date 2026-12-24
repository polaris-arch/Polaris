package com.polaris2.app

/**
 * One Activity/window's privacy-cover handshake, confined to that window's UI thread.
 * The typed ticket belongs to this owner; the serial is only the existing Web bridge wire token.
 */
internal class PrivacyCoverResumeGate {
    internal class Ticket internal constructor(val legacySequence: Int)

    private var sequence = 0
    private var pending: Ticket? = null

    val legacySequence: Int get() = sequence

    fun begin(): Ticket = Ticket(++sequence).also { pending = it }

    fun invalidate() {
        sequence++
        pending = null
    }

    fun admits(ticket: Ticket): Boolean = pending === ticket
}
