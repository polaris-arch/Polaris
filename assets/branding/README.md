# Polaris brand source

The Slint Dashboard, About page, update window and Android launcher generator
all read `assets/branding/polaris-logo.svg` directly.

The path relocation does not alter the geometry or raster outputs. The 20
existing PNGs and two adaptive-icon XMLs were not changed or regenerated.
The background color XML changes only its source-path comment; the manifest
records the new path and that comment-only hash. The optional, pinned
renderer replay in the launcher contract remains unchanged.

Path-relocation evidence: against branch base `0aed6ef`, all 20 derived SVG
buffers and their renderer arguments/destinations were byte-equal in an
isolated input capture (plan SHA-256
`647fb9a2e04b6d2fc9becbd05a5dc68dcef172ce6fb0d4540294f9e651e19592`).
No renderer process was started. The launcher manifest and all 23 tracked
asset hashes were checked; the optional `rsvg-convert 2.61.3` replay was
not run in the current environment.

## Tray artwork masters

The four vectors in `tray/` are the editable, platform-independent masters
for the connected, connecting, idle, and error states. The shipped black/white
PNG variants live in `app/icons/`. The native tray includes these
images from `app/src/slint_extras/tray_system.rs`. The move preserved
both the vectors and the existing PNGs.
