package org.polaris.android.system

import java.util.concurrent.Callable
import java.util.concurrent.Executors

private val boundary = SystemBoundary()
private val key = AttemptKey("epoch-1", "run-7", "birth-A")
private val admitted = StartAdmission(StartGate.ADMITTED, StartGate.ADMITTED, StartGate.ADMITTED, StartGate.ADMITTED)
private val stopped = OwnerEvidence("epoch-1", 11, RuntimePhase.Stopped, Consent.GRANTED, admitted)
private val running = stopped.copy(phase = RuntimePhase.Running(key))
private fun refused(reason: Rejection) = Decision.Refuse(reason)

private fun permit(origin: Ingress, action: SystemAction, evidence: OwnerEvidence = stopped) =
    (boundary.action(origin, action, evidence) as Decision.Authorize).permit

private fun prompt(boundary: ConsentBoundary, host: ConsentHost): ConsentTicket =
    (boundary.request(host, Consent.REQUIRED) as ConsentRequest.LaunchPrompt).ticket

fun main() {
    val cases = linkedMapOf<String, () -> Unit>(
        "launcher and notification navigation never grants an action or permission prompt" to {
            check(boundary.openUi(Ingress.LAUNCHER) == Decision.OpenUi)
            check(boundary.openUi(Ingress.NOTIFICATION) == Decision.OpenUi)
            check(boundary.openConsent(Ingress.NOTIFICATION) == refused(Rejection.UNSUPPORTED_INGRESS))
            check(boundary.action(Ingress.LAUNCHER, SystemAction.Connect, stopped) == refused(Rejection.UNSUPPORTED_INGRESS))
        },
        "boot and always-on never open UI or consent, even when missing permission" to {
            for (origin in listOf(Ingress.BOOT, Ingress.ALWAYS_ON)) {
                check(boundary.openUi(origin) == refused(Rejection.UNSUPPORTED_INGRESS))
                check(boundary.openConsent(origin) == refused(Rejection.UNSUPPORTED_INGRESS))
                check(boundary.action(origin, SystemAction.Connect, stopped.copy(consent = Consent.REQUIRED)) ==
                    refused(Rejection.NEEDS_CONSENT))
            }
        },
        "manual, saved quick, boot setting and always-on admission are independent" to {
            val current = stopped.copy(start = admitted.copy(
                quick = StartGate.CONFIG_REQUIRED,
                boot = StartGate.BLOCKED_OR_UNKNOWN,
            ))
            check(boundary.action(Ingress.FOREGROUND_UI, SystemAction.Connect, current) is Decision.Authorize)
            check(boundary.action(Ingress.WIDGET, SystemAction.Connect, current) == refused(Rejection.NEEDS_SETUP))
            check(boundary.action(Ingress.BOOT, SystemAction.Connect, current) == refused(Rejection.OWNER_UNAVAILABLE))
            check(boundary.action(Ingress.ALWAYS_ON, SystemAction.Connect, current) is Decision.Authorize)
        },
        "tile and widget consent is explicit rather than a side effect of a denied action" to {
            for (origin in listOf(Ingress.TILE, Ingress.WIDGET)) {
                check(boundary.openConsent(origin) == Decision.OpenConsentHost)
                check(boundary.action(origin, SystemAction.Connect, stopped.copy(consent = Consent.REQUIRED)) ==
                    refused(Rejection.NEEDS_CONSENT))
            }
        },
        "authorized quick action carries one consumable matching operation" to {
            val grant = permit(Ingress.TILE, SystemAction.Connect)
            check(grant.claim(stopped) == SystemAction.Connect)
            check(grant.claim(stopped) == null)
        },
        "stale revision, owner epoch, consent and accepted config invalidate a permit permanently" to {
            val stale = listOf(
                stopped.copy(ownerRevision = 12),
                stopped.copy(ownerEpoch = "epoch-2"),
                stopped.copy(consent = Consent.REQUIRED),
                stopped.copy(start = admitted.copy(quick = StartGate.BLOCKED_OR_UNKNOWN)),
            )
            for (fresh in stale) {
                val grant = permit(Ingress.TILE, SystemAction.Connect)
                check(grant.claim(fresh) == null)
                check(grant.claim(stopped) == null)
            }
        },
        "parallel claims for one permit cannot both succeed" to {
            val grant = permit(Ingress.TILE, SystemAction.Connect)
            val pool = Executors.newFixedThreadPool(4)
            try {
                val results = pool.invokeAll(List(20) { Callable { grant.claim(stopped) } })
                check(results.count { it.get() == SystemAction.Connect } == 1)
            } finally {
                pool.shutdownNow()
            }
        },
        "old attempt stop is rejected after same-process replacement" to {
            val grant = permit(Ingress.NOTIFICATION, SystemAction.Stop(key), running)
            check(grant.claim(running.copy(phase = RuntimePhase.Running(key.copy(birthNonce = "birth-B")))) == null)
        },
        "stale rendered notification cannot acquire a permit for a replacement run" to {
            val replacement = running.copy(phase = RuntimePhase.Running(key.copy(birthNonce = "birth-B")))
            check(boundary.action(Ingress.NOTIFICATION, SystemAction.Stop(key), replacement) ==
                refused(Rejection.STALE_TARGET))
        },
        "notifications stop only and existing owned stop survives consent revoke" to {
            val revoked = running.copy(consent = Consent.REQUIRED)
            check(permit(Ingress.NOTIFICATION, SystemAction.Stop(key), revoked).claim(revoked) == SystemAction.Stop(key))
            check(boundary.action(Ingress.NOTIFICATION, SystemAction.Connect, revoked) ==
                refused(Rejection.UNSUPPORTED_INGRESS))
        },
        "stopping and cleanup unknown do not equal stopped or permit restart" to {
            for ((phase, reason) in listOf(
                RuntimePhase.Stopping(key) to Rejection.OWNER_BUSY,
                RuntimePhase.CleanupUnknown(key) to Rejection.OWNER_UNAVAILABLE,
            )) {
                val current = stopped.copy(phase = phase)
                check(boundary.action(Ingress.BOOT, SystemAction.Connect, current) == refused(reason))
                check(boundary.action(Ingress.NOTIFICATION, SystemAction.Stop(key), current) == refused(reason))
            }
        },
        "widget live routing requires the real matching run, never the launch activity" to {
            val route = SystemAction.SetRouting(RoutingMode.SMART, key)
            check(permit(Ingress.WIDGET, route, running).claim(running) == route)
            check(boundary.action(Ingress.NOTIFICATION, route, running) == refused(Rejection.UNSUPPORTED_INGRESS))
            check(boundary.action(Ingress.TILE, route, running) == refused(Rejection.UNSUPPORTED_INGRESS))
            check(boundary.action(Ingress.WIDGET, route, running.copy(
                phase = RuntimePhase.Running(key.copy(birthNonce = "birth-B")),
            )) == refused(Rejection.STALE_TARGET))
            check(boundary.action(Ingress.WIDGET, route, stopped) == refused(Rejection.NEEDS_SETUP))
        },
        "stale birth result cannot collide with a separate process epoch" to {
            check(runCatching { stopped.copy(ownerEpoch = "epoch-2", phase = RuntimePhase.Running(key)) }.isFailure)
        },
        "consent window requires resumed current host and does not launch on unknown or already granted" to {
            val consent = ConsentBoundary()
            val host = consent.attach()
            check(consent.request(host, Consent.REQUIRED) == ConsentRequest.HostNotResumed)
            consent.setResumed(host, true)
            check(consent.request(host, Consent.UNKNOWN) == ConsentRequest.Unavailable)
            check(consent.request(host, Consent.GRANTED) == ConsentRequest.AlreadyGranted)
        },
        "permission success requires both OS acceptance and fresh grant, and can arrive before resume" to {
            val consent = ConsentBoundary()
            val host = consent.attach()
            consent.setResumed(host, true)
            val first = prompt(consent, host)
            check(consent.finish(first, PromptResult.ACCEPTED, Consent.REQUIRED) == ConsentReceipt.DENIED)
            val next = prompt(consent, host)
            consent.setResumed(host, false)
            check(consent.finish(next, PromptResult.ACCEPTED, Consent.GRANTED) == ConsentReceipt.GRANTED)
            check(consent.finish(next, PromptResult.ACCEPTED, Consent.GRANTED) == ConsentReceipt.STALE)
        },
        "unknown platform state after success is unavailable, not explicitly denied or granted" to {
            val consent = ConsentBoundary()
            val host = consent.attach()
            consent.setResumed(host, true)
            val ticket = prompt(consent, host)
            check(consent.finish(ticket, PromptResult.ACCEPTED, Consent.UNKNOWN) == ConsentReceipt.UNAVAILABLE)
            check(consent.finish(ticket, PromptResult.ACCEPTED, Consent.GRANTED) == ConsentReceipt.STALE)
        },
        "cancellation waits for underlying prompt and cannot become a grant" to {
            val consent = ConsentBoundary()
            val host = consent.attach()
            consent.setResumed(host, true)
            val ticket = prompt(consent, host)
            consent.cancel(ticket)
            check(consent.request(host, Consent.REQUIRED) == ConsentRequest.Busy)
            check(consent.finish(ticket, PromptResult.ACCEPTED, Consent.GRANTED) == ConsentReceipt.CANCELLED)
            check(consent.request(host, Consent.REQUIRED) is ConsentRequest.LaunchPrompt)
        },
        "rotation and stale receipt cannot grant or consume a different live ticket" to {
            val consent = ConsentBoundary()
            val oldHost = consent.attach()
            consent.setResumed(oldHost, true)
            val oldTicket = prompt(consent, oldHost)
            val host = consent.attach()
            consent.setResumed(oldHost, true)
            check(consent.request(host, Consent.REQUIRED) == ConsentRequest.HostNotResumed)
            consent.setResumed(host, true)
            check(consent.request(host, Consent.REQUIRED) == ConsentRequest.Busy)
            check(consent.finish(oldTicket, PromptResult.ACCEPTED, Consent.GRANTED) == ConsentReceipt.CANCELLED)
            val ticket = prompt(consent, host)
            check(consent.finish(oldTicket, PromptResult.ACCEPTED, Consent.GRANTED) == ConsentReceipt.STALE)
            check(consent.finish(ticket, PromptResult.DENIED, Consent.GRANTED) == ConsentReceipt.DENIED)
        },
        "destroyed host cannot complete a previously launched permission prompt" to {
            val consent = ConsentBoundary()
            val host = consent.attach()
            consent.setResumed(host, true)
            val ticket = prompt(consent, host)
            consent.detach(host)
            check(consent.finish(ticket, PromptResult.ACCEPTED, Consent.GRANTED) == ConsentReceipt.CANCELLED)
        },
    )
    for ((name, test) in cases) {
        test()
        println("PASS $name")
    }
    println("Android pure system boundary: ${cases.size}/${cases.size}")
}
