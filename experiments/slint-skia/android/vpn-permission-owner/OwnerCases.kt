package com.polaris2.app.vpn

private data class Request(val value: String)

fun main() {
    val a = Request("a")
    val b = Request("b")
    val cases = listOf<Pair<String, (VpnPermissionResultOwner<Request>) -> Unit>>(
        "matching reply settles once" to { o ->
            o.begin(a)
            check(o.pendingRequest === a && o.finish(a))
            check(o.pendingRequest == null && !o.finish(a))
        },
        "equal but distinct reply cannot consume a slot" to { o ->
            o.begin(a)
            val wrong = a.copy()
            check(a == wrong && !o.finish(wrong) && o.pendingRequest === a)
            check(o.finish(a))
        },
        "cancellation reserves the slot until its exact platform result" to { o ->
            o.begin(a)
            check(o.cancel() === a && o.cancel() == null && o.pendingRequest === a)
            check(runCatching { o.begin(b) }.isFailure)
            check(!o.finish(b) && o.pendingRequest === a && !o.finish(a))
            check(o.pendingRequest == null)
            o.begin(b)
            check(o.finish(b))
        },
        "abandon cannot erase a successor" to { o ->
            o.begin(a)
            o.abandon(a)
            check(o.pendingRequest == null)
            o.begin(b)
            o.abandon(a)
            check(o.pendingRequest === b && !o.finish(a) && o.finish(b))
        },
        "destroy removes its reservation; late replies cannot affect a successor" to { o ->
            o.begin(a)
            check(o.cancel() === a)
            o.clearAfterDestroy()
            check(o.pendingRequest == null && !o.finish(a))
            o.begin(b)
            check(!o.finish(a) && o.pendingRequest === b && o.finish(b))
        },
    )
    for ((name, test) in cases) {
        test(VpnPermissionResultOwner())
        println("PASS: " + name)
    }
}
