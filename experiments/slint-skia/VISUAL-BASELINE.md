# Visual carry-forward and adaptive acceptance

The existing approved Polaris interface is the visual reference. The P140
design/resources remain the design source, and the production App provides
the behavior and platform-specific layout reference. Reuse page appearance and interactions, not the Tauri hierarchy,
runtime or styling framework. Native Slint may structure pages differently; keep
shared tokens, controls, charts and motion primitives in the native design-system
folders, and feed them typed resolved models. Freeze and record the
reference build, related design assets, locale, theme, text scale, logical and
physical dimensions, and callback state together. The isolated Slint Home and
Nodes fixtures prove wiring and are **not** a visual baseline or P140 parity.

## Preserve by default

- Navigation and content hierarchy, control placement, wording and gestures;
  shared type/spacing/icon/color tokens and their light/dark/RTL semantics.
  Reuse the source projection; do not recreate a palette in the .slint page.
- Existing data/interaction distinctions. Size changes must not reset the
  selection, pending transaction, scroll position or current view when the
  task doesn't change. Keep native menus/sheets and keyboard behavior where
  the accepted platform behavior calls for them.
- For equal sizes and states keep pixels stable wherever the regression
  fixture remains the same. For the migration itself, compare actual App and
  new UI under matched data and dimensions; same-engine A/A can only check
  repeatability. No tolerance or mask can retroactively upgrade a strict test.

## Improve only a demonstrated layout problem

Use the **usable content pane**, after real insets, platform navigation rails,
text scale and any measured fold/hinge, not raw device type or screen width.
This follows the production measurements in
`ui/src/mobile/MobileShell.tsx:370–436` (net pane width, fit per split side,
and narrow/smaller fallback). Don't turn a wide software split, a normal
tablet and a physical hinge into one breakpoint rule.

Prefer existing single-pane or wrapped-content fallback over a new layout,
then fix the smallest defect: clipped control, forced horizontal scroll,
unusable column, unbounded label or unsafe hit region. Record the old and new
viewport and the measurable improvement for each exception. Keep the accepted
P140 scope and frozen production receipts separate; this migration does not
reopen or overwrite them.

The first Home fixture correction targets two concrete cases: a 390px-wide
view must not be forced to 400px, and a short landscape view must reach the
same pending action without changing full-height theme, cards or footer.
Both are synthetic geometry/interaction gates, not a certification of native
safe areas, IME, hinges or system bars.

## Optional chart and motion proposals

Home topology and rate charts may improve legibility without revising the
surrounding page. Keep direction, up/down colors, distinction between missing
and zero measurements, real point intervals and scale honest. Compare the
same synthetic or authorized data in paired screenshots; do not imply that
the proposal, hover effects or chart values are already production behavior.

Motion is an optional presentational layer once a page/action commits. Prefer
a short opacity cue, leave content and focus available immediately, and avoid
animating geometry when it would move controls. Honor an explicit host
reduced-motion input; unknown defaults to no animation. OS preference
integration, actual perceived timing and assistive-technology checks are
separate from the fixture behavior.
