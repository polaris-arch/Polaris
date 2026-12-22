# Linux staged launch

The shipped Linux adapter and the staged Slint native launcher share the
same D-Bus transport. The explicit `--linux-desktop-admission` path starts
an isolated temporary AppRuntime only after acquiring the name and
publishing the callback; a secondary does not initialize a profile.
The staging owner generates and retains its own temporary directory and
consumes the same one-use workspace custody as the production desktop host.
It does not run production transfer/elevation policy against a fake path,
read a prior installation, or accept a path supplied by the caller. The
shipping and isolated entrypoints claim the same desktop process publication
slot before assembling the runtime and confirm the actual host-owned
runtime before proceeding. Closing or recalling a window does not reopen
that slot; a normal product restart launches a new process. The callback admits a bounded recall before replying; the Slint loop separately
restores the window and statistics attachment. An unavailable name owner
or receiver is an error in this mode, not permission to launch a runtime.
The old plugin still permits its historical no-bus fallback.

This is a private-session mode, not a public launch flag. Keep the test
processes inside the same disposable Unix session, not the signed-in desktop
session. Set `POLARIS_MIGRATION_PRIVATE_DBUS="$DBUS_SESSION_BUS_ADDRESS"`
inside that session before explicitly launching the candidate. The staging
window can hide without leaving its event loop; SIGINT requests shutdown.
The default and headless proof modes do not claim the installed name.

The shared Rust library has exact wire and queue tests. Run its two-process
contract in an environment with private Unix sockets:

```sh
cargo test --locked -p polaris-linux-instance
dbus-run-session -- cargo test --locked -p polaris-linux-instance \
  --test session -- --ignored
```

Neither this mode nor the test migrations select a real profile, start a
Core, ship a tray, replace an installer, or validate native focus behavior
under a window manager. A build/run of the full UI still requires the
current legacy runtime build dependencies and a display for graphical
testing.

For a locked development source check, use `python3 check.py --offline`
once the dependencies and native build tools are available. The check uses
the repository's desktop dependency patches, with the same-version upstream
derive macro required by Slint's isolated compiler workspace. It does not
build or check an installer. On an isolated debug checkout without bundled
payloads, the Tauri build script only needs the configured Linux and dashboard
resource directories to exist, even if they are empty. Do not create
placeholder executable files or use empty directories for release builds.

For an isolated source-level window lifecycle check, use
`python3 check.py --offline --test-lifecycle`. It uses the Slint testing
backend and a temporary, stopped AppRuntime, with the same recall callback
but no operating-system bus registration. This is separate from the real
Unix D-Bus and installed-window acceptance.

## Formal startup handoff still open

The shipping setup still owns trusted Core roots, bundled rule preparation,
system-proxy recovery, WARP queue draining, lifecycle/event projections,
process schedulers and native window/session handling. The isolated launcher
does not perform that setup. Sharing the one-time publication slot is not
permission to attach those effects to a temporary profile, change the
installer, or promote this proof to a normal launch route.
