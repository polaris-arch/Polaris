# Desktop update window ownership

The product uses `app/src/slint_extras/update_popup.rs` for initial
presentation, replay and close. `PopupHost::present` serializes opening.
`UpdaterRuntime::present_desktop_popup` holds the existing owner lock and
preserves an attached download in progress. Creation failures release only
the generation that failed.

| Operation | Live path |
| --- | --- |
| Initial display | `PopupHost::render` projects the current publication and seeds the hidden `DesktopUpdateWindow`. The host sets its appearance and monitor position, binds actions, checks the generation again and shows it. |
| Changes | The current window reuses its controls for the same generation. `BoundPopupView::apply_frame` rejects earlier publications and other windows. Locale and theme changes read the latest state without moving the popup. |
| Input | Mouse, keyboard and native close use the displayed receipt. `commands/updater/app_update.rs` admits the action at the current owner before effects run. |
| Terminal state | The owner schedules dismissal for the specific Done or NoUpdate publication. Replay cannot extend the deadline. `Transport::enqueue_close` only hides the matching generation. A successful enqueue records a request. The window event records destruction. |

## Platform checks

On Windows, macOS and Linux (X11 and Wayland), open the window while a
different window has a focused input. Check initial focus, taskbar or
switcher visibility and whether deliberate input reaches the controls.
On a second monitor with a different scale, check first-frame placement,
then ensure progress, locale and theme updates preserve focus and position.
Close and reopen quickly to check that the old close request cannot affect
the replacement window. Keep these observations separate from the headless
tests.
