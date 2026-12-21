# Desktop startup admission proof

This deliberately small proof uses real competing **Linux processes**, but only
with explicitly initialized disposable directories from `ProofProfile`. It
does not open or write a real profile, create a window, open a listener or
socket, start a Core, acquire a TUN, or call a Helper. Nothing here is an
installation, profile-transfer, or upgrade flow.

## Contract

- Before any configuration writer, Core, or other process-owned service starts,
  the launcher must acquire one exclusive, nonblocking profile lease. A busy,
  invalid, unsupported, or unavailable lease fails closed. Contention does
  not imply the first process has finished startup or created a UI endpoint,
  and this proof does not forward activation.
- The application **owner** holds the lease beyond startup, including the
  listener-not-ready interval and any window hide/close/reopen period. Normal
  release is after verified shutdown of owned services, never when the window
  disappears. The proof's guard uses a non-clonable OS handle.
- The kernel releases this proof's lock on process death. That permits a future
  contender to enter **recovery**; it is not evidence the old Core, route,
  marker, or service is gone. Startup reconciliation remains mandatory in the
  real owner before mutation or process launch.
- Linux locks the already-open, checked directory inode with
  `std::fs::File::try_lock`. No lock pathname is created or unlinked during
  acquisition or release. The synthetic root is held stable for the entire
  proof and cannot be renamed/replaced by participants. A production lease
  key must instead be stable across profile rename, migration, old/new launch
  entries, and OS-specific activation, and must be verified before giving any
  launcher a writer/service capability. This is advisory between cooperating
  processes, not a security boundary against another process with the same UID.
- The contract fails closed as **Unsupported** on other OSes in this crate.
  The Linux test is for the local temporary filesystem, not a filesystem lock
  compatibility assertion. Do not extend it to macOS or Windows by assumption.

## Run

```sh
cargo test --locked --manifest-path experiments/slint-skia/desktop-admission/Cargo.toml
```

Tests drive a native child binary via anonymous stdin/stdout pipes (test
orchestration only). They cover simultaneous launch, contention before any
listener can be ready, normal release, forced exit and clean reacquisition,
different proof profiles, zero acquisition-side filesystem writes, and refusal
of aliases, nonproof directories, and misconfigured permissions. They exercise
the lock, not product startup/recovery or true UI reopen.

## Polaris baseline anchors

At dev `1964c385bdae9e1d159bddef2051531254289c12`,
`src-tauri/src/lib.rs:879–908,1759–1766` documents Windows' earlier
mutex-to-listener gap, verification before letting contenders advance, and the
different Linux/macOS paths. The retained invariant is ownership before any
writer, not the plugin or platform-specific historical mechanism. Existing
safe Rust file-lock usage is visible in `crates/system-integration/src/proxy.rs`,
but system-proxy marker mutation is a different ownership domain. The isolated
Slint `src-tauri/src/slint_desktop.rs` process-local guard offers no
cross-process exclusivity for a production profile.
