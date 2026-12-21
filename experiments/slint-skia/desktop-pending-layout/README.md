# Desktop pending/apply slot, layout-only probe

Opt-in presentation study. It neither implements nor simulates a pending
transaction. No action, fake count, backend, profile, host service, or installed
App is involved. The boolean `attach-slot` belongs only to the geometry fixture;
it is not proposed as a state interface for production.

## Source anchors

- Production dev `1964c385b`: `ui/src/components/layout/AppShell.tsx:235–244`
  docks the bar between the scrolling main content and the status bar.
  `ui/src/styles/components.css:20,893–896` gives body content horizontal
  insets, while the pending strip only pads its own contents and paints a
  full-width square background. Desktop chrome has platform-specific offsets
  in `ui/src/styles/index.css:593–618`. Avoid copying its gutter arithmetic.
- Production dev `1964c385b`: `PendingChangesBar.tsx:103–138,248–274,457–514`
  composes owned staged, saved, apply, durability, runtime/native/host
  reconciliation and modal state. A hidden strip does not own/remount the
  conflict or confirmation flow. See `pending-bar-logic.ts:527` and
  `src-tauri/src/runtime/proxy/runtime_config.rs:8892–8995` for ownership and
  typed Apply execution entry points.
- Experimental Slint `c32fc4c`: `ui/dashboard.slint:125–127,162–164,260–300`
  renders only a placeholder inside the Home scroll. No native Dashboard code
  feeds its pending property or connects its Apply/Reset; do not elevate that
  placeholder. This study does not alter that renderer fixture or bind production.

## Proposed placement

Place the content viewport and global dock in the **same** inset main column;
sidebar and display chrome remain outside. The dock is a sibling of the scroll
viewport, above the status footer, separated by the existing 8px spacing token. It has no item or vertical spacing when no
surface is mounted. The body card and pending skin share `DesktopFrame.card-radius`
(`SharedDesign.r`, 11px, matching the desktop `.card` rule), and the same 1px
border width. The skin uses the opaque Polaris warning fill. It is not a mobile material or
glass adaptation. Only the warning skin is exercised. Error/uncertain visual
variants, accessibility actions and localization await the actual projection;
none are approximated here.

Next production slice: publish a typed, read-only Rust dashboard projection
derived from the existing staged/save/transaction owners, then drive mounting
from that projection. Preserve correlation and reconcile/confirmation ownership.
Defer actions until the same backends have deterministic receipt tests; do not
derive visibility from a count or a nonempty phase string alone.

## Repeat headlessly

```sh
cargo test --locked --offline --manifest-path experiments/slint-skia/desktop-pending-layout/Cargo.toml
```

Using Slint 1.19.1 in-process testing backend: four desktop widths (720, 980,
1360, 1680 logical px), left/right/absent sidebar layouts, scroll retention,
zero mount/unmount cost, and solid fill parity for both palettes. These do not
claim any desktop host or actual Apply workflow has passed.

## Desktop action visual checkpoint

The existing 32px action nearly filled the 36px strip. A before/after
review compared 26px and 28px controls on the same actual App component
in both themes. Use a 28px action with the existing 6px small radius and
4px vertical inset in the 36px strip. This leaves the keyboard outline
inside the border, preserves the current text and solid primary/secondary
roles, and leaves button width determined by localized content. The strip is
separated from the status bar by 8px. Do not apply this rule to the inline
Home warning, mobile pending actions, or controls elsewhere.

The Web reference implements this target; the Slint dock fixture tests only
the frame until its actions are bound to their existing owner. Run
`desktop-pending-actions.browser.test.ts` with `POLARIS_BROWSER_TESTS=1`
to verify actual Chromium geometry, contrast, focus and Chinese/Russian
layouts. This is not installed-App or Slint action acceptance.
