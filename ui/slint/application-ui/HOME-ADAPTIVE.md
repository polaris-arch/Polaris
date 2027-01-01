# Mobile Home layout

The host provides window-local rectangles in logical pixels after navigation and
safe insets. [place_in_viewport](src/home_adaptive.rs) validates them in reading
order. A continuous window and three adjoining flat panes each supply one
reading surface. A book supplies two safe surfaces when both fit. An uncertain
fold uses only a reported safe pane.

[MobileHomeGrid](../screens/mobile-home-grid.slint) sizes the six cards from
available space, text scale and the measured controls. The connection state
and number of active requests do not change their positions. The grid mirrors
horizontal positions for right-to-left text. On short landscape screens the two
distribution cards can collapse to strips that open the full details.

[Dashboard](../screens/dashboard.slint) links the scrolling of book panes.
Tabletop keeps the list in the upper pane, extends scrolling under the status
area and uses the lower pane for actions. The trend and rankings use the
existing Home subscription. The ranking fills its card from the top and
opens the full searchable list on demand.

Run the application and interaction tests from the repository root.

```sh
cargo test --manifest-path ui/slint/Cargo.toml --locked --offline -p polaris-application-ui -p polaris-slint-ui-interaction --lib
```
