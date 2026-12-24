package com.polaris2.app.vpn

/** Existing process lifecycle receipts, independent of their host transport. */
internal sealed interface AndroidLifecycleNotice {
    data object SystemStartChanged : AndroidLifecycleNotice
    data class SetRouting(val mode: String) : AndroidLifecycleNotice
    data class Terminal(
        val target: MainKernelExactTarget,
        val state: TerminalState,
    ) : AndroidLifecycleNotice {
        enum class TerminalState(val wireValue: String) {
            Unavailable("unavailable"),
            Closed("closed"),
        }
    }
}

/** Receipts and already-issued routing intents, never authority over an attempt. */
internal fun interface AndroidLifecycleSink {
    fun send(notice: AndroidLifecycleNotice)
}
