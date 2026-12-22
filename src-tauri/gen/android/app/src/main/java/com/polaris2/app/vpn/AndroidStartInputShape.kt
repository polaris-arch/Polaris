package com.polaris2.app.vpn

/** Text shape only: this neither authorizes a VPN session nor verifies its configuration. */
internal object AndroidStartInputShape {
    fun validRunId(runId: String): Boolean =
        runId.isNotBlank() && runId.length <= 128 && runId == runId.trim()

    fun validOptionalClaim(claim: String?): Boolean =
        claim == null || (claim.isNotBlank() && claim.length <= 8192)
}
