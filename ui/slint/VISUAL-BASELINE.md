# Visual regression checks

Compare the same screen, data and action state in both builds. Record each
revision, assets, locale, theme, text scale, logical viewport and physical
frame size. Use the [shared design system](design-system/README.md) for
colors, spacing, typography and controls.

## Preserve by default

- Keep navigation order, control placement, wording, gestures and bidirectional
  text behavior consistent. A resize should preserve the selected item, scroll
  position and pending edits.
- Compare full frames at matching dimensions. Keep repeatability checks,
  component tests and platform comparisons separate. For a strict pixel match,
  compare every RGBA value without masking, cropping or tolerance.

## Adaptive layout

Measure the usable space in each pane after system insets, navigation, the
keyboard and any reported hinge. Check compact and wide layouts as well as
window resizing. A software split does not establish a physical fold.

Verify the [Home layout](application-ui/HOME-ADAPTIVE.md) in a 390 px pane.
In short landscape windows, keep pending actions reachable. Check [mobile
navigation and safe areas](application-ui/MOBILE-CHROME.md) with the platform's
own window data.

## Desktop pending dock reference

The desktop reference uses 28px controls with a 6px radius and 4px vertical
insets in the 36px dock. An 8px gap separates the dock from the status bar.
The focus outline fits inside the dock and localized labels determine button
width. Home uses the same desktop dock as the other pages. On mobile the
controls follow the page gutters and stay clear of the keyboard.

## Charts and motion

Compare charts using identical data and timestamps. Check that direction,
upload and download colors, sample spacing and the distinction between zero
and missing data survive a resize. Verify that transitions preserve focus and
leave controls available. Check reduced motion on the target platform.
