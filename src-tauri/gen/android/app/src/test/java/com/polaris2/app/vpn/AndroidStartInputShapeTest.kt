package com.polaris2.app.vpn

import org.junit.Assert.assertEquals
import org.junit.Test

class AndroidStartInputShapeTest {
    @Test fun runIdPreservesExactExistingText() {
        val values = listOf(
            "" to false, " " to false, "\u00a0" to false, " a" to false, "a " to false,
            "\na" to false, "a\u00a0" to false, "a b" to true, "中" to true,
            "x".repeat(128) to true, "x".repeat(129) to false,
            "😀".repeat(64) to true, "😀".repeat(65) to false,
        )
        values.forEach { (value, accepted) ->
            assertEquals(accepted, AndroidStartInputShape.validRunId(value))
        }
    }

    @Test fun claimIsOptionalOpaqueAndLimitedInUtf16CodeUnits() {
        val values = listOf(
            null to true, "" to false, "\t\n" to false, "\u00a0" to false,
            " claim " to true, "x".repeat(8192) to true, "x".repeat(8193) to false,
            "😀".repeat(4096) to true, "😀".repeat(4097) to false,
        )
        values.forEach { (value, accepted) ->
            assertEquals(accepted, AndroidStartInputShape.validOptionalClaim(value))
        }
    }
}
