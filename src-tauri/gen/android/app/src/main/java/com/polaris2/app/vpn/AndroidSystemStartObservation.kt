package com.polaris2.app.vpn

/** A system-start observation is not a start, stop, or adoption authority. */
internal enum class AndroidSystemStartPhase(val wireValue: String) {
    Starting("starting"),
    Ready("ready"),
    Closing("closing"),
    Unavailable("unavailable"),
}

/** The phase and exact target come from a single read of the existing system attempt. */
internal data class AndroidSystemStartObservation(
    val phase: AndroidSystemStartPhase,
    val target: MainKernelExactTarget,
)
