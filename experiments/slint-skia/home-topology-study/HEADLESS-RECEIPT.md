# Compact topology wiring: headless receipt

Baseline: migration commit `90437b0480c3f15002bbfe142af9af3424ca00de`.
The typed study sources were reproduced byte-for-byte from local
`6cf940bb570272d9d9884b418d6a35a5d82c71e7`. The stats-engine subtree was
unchanged (`6652be78239bf311005e041b702743c2b5c57f4b`).

With Rust 1.100.1 and Slint 1.19.1, the fixture was regenerated, the test
objects were rebuilt, and the test binary was linked locally using cached
dependencies. All 13 tests passed: seven projection contracts and six
headless Slint tests. The joined test sends a synthetic input through the
existing stats-engine aggregate, the typed Rust view, and the actual
`CompactTopology` study component. It verifies initial loading, receipt
publication, read-only inspection, and clearing when hidden. The test inputs
are synthetic; no running Core or user connection data is involved.

This directory is an opt-in study, not a product homepage. It does not
change homepage cards or ordering, foldable layouts, navigation, themes,
colors, existing connection entry points, or Tauri asset retirement. The
production path still uses `stats_project_topology` to read through the
existing AppRuntime stats owner. A native consumer must attach to that same
owner and carry generation, query, slot budget, and sequence before product
acceptance. No CI, native device, or installer acceptance was performed.
