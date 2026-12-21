# Home interaction motion specimen

Uses the native, reusable `../design-system/motion-cue.slint`. Intent changes
remain immediate: no page waits for a transition and no incoming/outgoing
shadow view intercepts focus or input. Only paint opacity changes. The page
cue uses 160 ms with the existing Polaris navigation easing; disclosure
uses 140 ms and receipt uses 160 ms ease-out. These are scoped candidate
timings, not a replica of the UIKit system transition.

The reduced-motion input is explicit, conservative true when unknown, and
zero-duration when true. Only a matching pending receipt can show success
or failure; timing never upgrades a request to success. The harness uses
synthetic actions and is neither OS preference plumbing nor native UI QA.
