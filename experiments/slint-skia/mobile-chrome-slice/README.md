# Mobile navigation and floating launcher

The reusable `design-system/mobile-chrome.slint` foreground renders the Rust
`mobile_chrome::navigation` plan, measured tab/launcher boxes, localized
names and existing palette inputs. It does not compute the physical edge,
mirror the result for RTL, create screens, change Home, choose a selected tab,
open a VPN connection, or own a launcher menu. Selecting the active tab still
emits its destination; the shell decides whether to pop/scroll to top.
The launcher takes the page-owned glyph and name when present; its fallback
is the existing three-dot `FloatingActionsMoreIcon`, not a new action.

Mobile destination identity/order and localization come from
`ui/src/mobile/destinations.ts` and its `mobileNav.*` locale keys.
The shell resolves localized names (including a Home status qualifier where
needed), not the Slint component. The SVGs retain the current shape and 1.8
stroke from `ui/src/components/Icons.tsx` (`NavHomeIcon`, `NavNodesIcon`,
`NavRulesIcon`, `NavConnectionsIcon`, `NavSettingsIcon`) and
`ui/src/shared/FloatingActions.tsx`. A read-only headless test supplies real
names from the Chinese locale, including the existing label “分流”.

Without a verified platform-composited backdrop, both surfaces use the
caller's same opaque fallback for `--m-nav-face`, from the current
`--material-card` token; other paint inputs correspond to the current
dock rim, foreground, selected `--flow-hi`, and marker tint. No added
palette or faux transparency. UIKit-owned and hidden navigation leave
this foreground unmounted. The measured content scrollport and any directional
alpha feather belong to the independent scroll-content layer; this component
does not paint a fade, blur a control, or install a transparent overlay over
status/navigation. No real backdrop, platform inset/hinge geometry, Home
badge, marker transition, nav focus-ring styling, launcher menus / direct
page actions, true-device accessibility or platform acceptance are claimed.

With the existing offline Rust/Slint cache:

```sh
cargo test --offline --locked --manifest-path experiments/slint-skia/mobile-chrome-slice/Cargo.toml
slint-viewer --edition 1.19 --check experiments/slint-skia/mobile-chrome-slice/fixture.slint
```

The fixture is an empty scroll surface with foreground controls, not a
prototype Home screen or a product route. A production host still needs
same-surface measured shell geometry and actual action handlers.
