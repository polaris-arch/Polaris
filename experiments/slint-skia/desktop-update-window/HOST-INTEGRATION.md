# Native update-popup host: shipping boundary is not enabled

Source checked against fixture parent `5524f58`, whose updater owner remains
unchanged from `7a172b4`. The Slint fixture is not a second updater and the
current Tauri popup remains the shipping route.

| Edge | Actual behavior and required next proof |
| --- | --- |
| Owner and shell selection | `src-tauri/src/runtime/updater.rs:146–147,290–305` fixes one slot to `PopupSession<TauriPopupTransport>`. `src-tauri/src/runtime/update_popup.rs:93–123` opens/reuses it; `commands/updater/app_update.rs:300–328,2266–2277` sends state / opens. Introduce host selection **at this slot/open seam**, not another updater/command or a second event loop alongside Tauri. A future host needs the same seeded Rust view while holding the owner slot, copy out a minimal frame, release locks before UI work, and preserve existing claims/receipts. |
| Placement | `runtime/update_popup.rs:256–269` converts current monitor full physical size/origin to logical coordinates, then truncates edge and subtracts window extent plus 16px. It does **not** use the work area despite the comment. Monitor lookup failure leaves default placement. Preserve this effective anchor unless product expressly chooses a work-area change. Existing transport resizes without anchoring again (lines 71–82). |
| Window behavior | `runtime/update_popup.rs:133–147,177–183,212–234` creates hidden, fixed, opaque, frameless, topmost, excluded from taskbar; it then calls show(). There is **no explicit non-activation flag**: vendored `tauri-utils/src/config.rs:2811` defaults focus to true. Generic Slint/Winit show is not a non-activating capability receipt. For Linux keep Tauri on unproven compositor/backend combinations, including one without a positioning path. Do not disable keyboard interaction to emulate inactive show. |
| Appearance | Initial native theme and title come from `runtime/update_popup.rs:127–159,202–210`; config updates route from `commands/config.rs:2840–2857` to `apply_popup_theme`. System theme must remain live for auto preference. Locale resolves saved choice + OS priority in `i18n.rs:282–311`, and the old browser popup refreshes after the language storage event (`ui/src/update-popup/main.ts:253–259`). Native host must coalesce config and OS theme/language changes into the same leased view, without an older refresh rolling back either. No permanently captured theme or locale. |
| Timing and close | The shipping popup now arms a close from the exact Done or NoUpdate publication under the publisher’s owner lock. Its receipt contains both window generation and publication revision. At expiry the owner checks the receipt, queues an ID-targeted Wry close, and clears the slot under one lock. Replay does not invalidate the receipt, but a newer publication or reopened owner does; a rejected enqueue retains the slot. Existing 800ms/3000ms delays, startup/tray entrypoints and download execution remain unchanged. This is a Tauri-peer close seam, not proof of a Slint or OS window. |

## What this checkout proves

`host_contract.rs` is an inert plan and guard, not a provider. Every native
capability receipt is required; the default is Tauri. The plan tells a future
provider to seed/place a hidden window before showing without activation.
Its per-window lane accepts combined owner/appearance revision receipts; if
either is older, it rejects the entire read and requests a fresh one. The
actual updater session now stamps each state publication inside the owner
before transport delivery; replay does not increment it. The shipping bridge
still must sample and stamp authoritative theme and locale, then apply only
the newest combined frame. No flag is wired to opt in.

Run the fixture's original offline command. New tests use an actual seeded
`PopupSession` for the opening plan and receipt gating. Mixed/negative coordinate samples
exercise geometry math only, not a live shell. The authenticated Linux Xvfb
preflight with TCP disabled failed at local and Unix server-listener startup;
no display or platform window test is reported from that environment.

## Shipping close seam receipt

The updater crate's offline popup suite passed 33 cases, including five for
phase gating, replay and idempotence, a reopened owner, same-generation
replacement, and a rejected window enqueue. The receipt identifies the exact
terminal publication before the owner lock is released; it does not add operation
correlation to the earlier asynchronous update check/download. No native Slint provider is
registered, and the existing update-popup HTML, ACL and packaging remain live.
A future provider must honor the same close receipt with its own window
identity, including testing rapid close/reopen against the real event loop
instead of treating an accepted Wry enqueue as an observed destruction.

## Action ownership seam

The shipping `update_popup_action` now asks `UpdaterRuntime::popup_action`
to admit the action while holding the same slot used by both startup and
tray. The result owns only the accepted action, invitation version and
channel. The existing effect arms (including Skip's existing store read,
Cancel's UI-only closure, Update/Retry recheck, and background downloads)
stay where they were and receive the same facts. The legacy command payload
and rejections are unchanged.

The Slint adapter's `on_action` offers the exact generation/publication it
displayed, via the same admission function in the headless tests. State
replay does not revoke that frame; a new invitation in the same phase does.
Corner Close/Escape is phase-agnostic in the same generation but cannot
target a reopened window. This does not connect a native effect dispatcher
or reserve an asynchronous check/download against a later publication.
Production transport, automation, terminal timers, build inputs and
permissions are unchanged.

## Internal native presenter wiring

`NativePopupDriver` borrows its caller's already-existing updater slot. Both
opening sources may call `present` on the **same** UI-thread driver after
publishing; same-generation reuse does not call the backend show or placement
operations again. The driver copies only display fields under the owner lock,
seeds hidden, checks the publication again after backend preparation, and
requires a verified inactive-show provider. Choosing legacy leaves the owner
slot in place. The production startup/tray paths still use the existing
Tauri window; this driver is not registered there and must not run alongside
that window for the same invitation.

Slint mouse, keyboard, and shell-close callbacks pass the frame receipt to
the current session, then hand the admitted intent and receipt to the original
effect executor's port **outside the lock**. A deferred executor must re-admit
the receipt before acting. No effect executor is installed by the fixture.
Terminal close takes the receipt and absolute deadline from the publisher
that produced the original Done or NoUpdate state. It uses one real Slint
timer, not replay or a synthetic tick counter; a repeated refresh cannot
postpone the deadline. At expiry it clears the owner only after the backend
accepts a nonblocking enqueue against the exact old component. Enqueue
success is not an observed OS destruction.

Headless tests inject an effect recorder and a shell that uses the Slint
testing backend to exercise rendering, event delivery and actual timer
scheduling. They **do not** prove non-activating show, taskbar exclusion,
monitor positioning, or first-frame placement on any OS. A real platform
provider and original live updater effect runner still have to be registered
on one owning event loop, and legacy/native selection must be exclusive.

## Independent native acceptance before any opt-in

For Windows, macOS, and separately Linux X11/Wayland, put a normal window in
front with a focused input, open a non-network updater fixture, and read which
OS window remains active before and after. Read actual popup point and logical
dimensions on a secondary mixed-DPI monitor; assert hidden-seeded first frame,
no taskbar/switcher item, and clickable/keyboard-accessible controls after
user interaction. Confirm early refresh and progress preserve focus, resize in
place, theme override/auto and locale update the same leased window, and a
delayed old-generation close cannot touch a reopened window. If any receipt
cannot be produced on the current backend, retain the Tauri route. This
acceptance does not download or install anything.
