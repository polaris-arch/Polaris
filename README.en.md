# Polaris

<div align="center">

[简体中文](README.md) · **English** · [繁體中文](README.zh-TW.md) · [Русский](README.ru.md) · [فارسی](README.fa.md)

[![release](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.github.com%2Frepos%2Fpolaris-arch%2FPolaris%2Freleases%2Flatest&query=%24.tag_name&style=flat-square&color=0E98A4&label=release)](https://github.com/polaris-arch/Polaris/releases/latest)
[![sing-box](https://img.shields.io/badge/sing--box-1.15-0E98A4?style=flat-square)](https://github.com/polaris-arch/sing-box-polaris)
[![platform](https://img.shields.io/badge/platform-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20Android-0E98A4?style=flat-square)](#install)
[![license](https://img.shields.io/badge/license-MIT-0E98A4?style=flat-square)](LICENSE)
[![stars](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.github.com%2Frepos%2Fpolaris-arch%2FPolaris&query=%24.stargazers_count&style=flat-square&color=0E98A4&label=stars)](https://github.com/polaris-arch/Polaris/stargazers)

</div>

**Polaris** is a cross-platform proxy client powered by [sing-box-polaris](https://github.com/polaris-arch/sing-box-polaris). Manage nodes and subscriptions, route traffic by rule, and inspect connections, egress, and live traffic.

[Releases and downloads](https://github.com/polaris-arch/Polaris/releases) · [Build for desktop or Android](docs/build-and-package.en.md) · [Sign your own iOS / iPadOS build](docs/ios-source-build.md) · [Troubleshooting](docs/troubleshooting.en.md)

## Get Polaris

Download installers from [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) when available. Use the assets listed for the chosen release, or follow the build guide if the package you need is not available.

| Platform | How to get it |
|---|---|
| macOS | DMG for Apple Silicon or Intel |
| Windows | x64 installer or portable package |
| Linux | amd64 DEB or AppImage |
| Android | ARM64, ARMv7, or universal APK (both ARM architectures, no x86) |
| iOS / iPadOS | Build and sign from source; no public IPA |

## Interface preview

### Desktop

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/en-US/dark/home.webp">
  <img src="docs/screenshots/en-US/light/home.webp" alt="Desktop home">
</picture>

<details>
<summary>More desktop screens</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/en-US/dark/nodes.webp">
  <img src="docs/screenshots/en-US/light/nodes.webp" width="46%" alt="Node management">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/en-US/dark/rules.webp">
  <img src="docs/screenshots/en-US/light/rules.webp" width="46%" alt="Routing rules">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/en-US/dark/connections.webp">
  <img src="docs/screenshots/en-US/light/connections.webp" width="46%" alt="Live connections">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/en-US/dark/settings.webp">
  <img src="docs/screenshots/en-US/light/settings.webp" width="46%" alt="Settings">
</picture>

</details>

### Mobile

**Android portrait**

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/en-US/dark/mobile-home.webp">
  <img src="docs/screenshots/en-US/light/mobile-home.webp" width="30%" alt="Mobile home">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/en-US/dark/mobile-nodes.webp">
  <img src="docs/screenshots/en-US/light/mobile-nodes.webp" width="30%" alt="Nodes and subscriptions">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/en-US/dark/mobile-rules.webp">
  <img src="docs/screenshots/en-US/light/mobile-rules.webp" width="30%" alt="Routing rules">
</picture>
</p>

<details>
<summary>iPhone Duo unfolded layout (simulated)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/en-US/dark/mobile-iphone-duo.webp">
  <img src="docs/screenshots/en-US/light/mobile-iphone-duo.webp" width="640" alt="Activity screen in the unfolded iPhone Duo layout, with app navigation on the right.">
</picture>

</details>

Screenshots use the Polaris development frontend and sample data. They follow GitHub’s light or dark appearance. The unfolded Duo preview simulates window geometry and omits native iOS controls.

## Features

- **Capture and routing:** TUN, desktop system proxy and local ports, smart/global/direct modes, and custom rules.
- **Nodes and private networks:** Manage subscriptions, self-hosted nodes, and private-network connections; measure node latency.
- **Connection diagnostics:** Inspect topology, rule hits, and live logs; check availability of streaming and AI services on demand.
- **DNS and configuration:** FakeIP, DoH / DoT, and configuration backup and restore.

<details>
<summary>Full capabilities and protocols</summary>

| Area | Capabilities |
|---|---|
| Traffic capture | TUN · System proxy / Local port (desktop) |
| Routing | Smart / Global / Direct · Custom rules · Per-app routing · Region routing (Smart mode, incl. back-to-China) |
| Proxy protocols | VLESS · VMess · Trojan · Hysteria 2 / 1 · TUIC · Shadowsocks · AnyTLS · Naive · Snell · SOCKS · HTTP · SSH · Tor[1](#tor-note) |
| Mesh connections[2](#mesh-note) | WireGuard · Tailscale · WARP (WireGuard) · OpenConnect · OpenVPN · MASQUE[3](#masque-note) |
| DNS | FakeIP · DoH / DoT · Node-domain resolver racing |
| Network controls | IPv6 toggle · Browser DoH blocking · WebRTC policy (TUN only) |
| Diagnostics | Connection topology · Live logs · Node speed tests with progress · Rule-hit display · Streaming and AI unlock detection |
| Operations | Subscription management · Config backup and restore with confirmation · Privacy lock · Desktop tray residency |
| App updates | Stable / Testing channels · Re-download the current version · Installer digest verification and missing-digest warnings |
| Desktop memory optimization | With automatic lightweight mode enabled, releases the main WebView after the main window stays hidden or minimized for 10 minutes; stats, connections, and logs subscribe on demand |

<a id="tor-note"></a>

1. Tor requires an available Tor executable and the necessary runtime conditions on the platform.

<a id="mesh-note"></a>

2. OpenConnect, OpenVPN, and MASQUE are added through Mesh. Internal-network routing also depends on configured internal subnets (meshRoutes); the entry category alone does not establish that routing capability.

<a id="masque-note"></a>

3. MASQUE uses sing-box’s own implementation and does not support Cloudflare’s official MASQUE access, including WARP over MASQUE. This limitation applies specifically to that access method.

</details>

## Install

Verify the download against `SHA256SUMS` if provided. On Windows, install the [official Microsoft WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) if it is missing.

### First install on macOS

macOS may report that the app is "damaged" or that the developer cannot
be verified. Unsigned or unnotarized builds may be blocked, but these
warnings do not establish safety; damage or malicious changes are also
possible.

1. Before installing, confirm that the DMG came from the project's
official Release and matches the intended platform and version.
Check the publisher's checksum if provided; a match does not prove
the absence of malware. For your own build, verify the source and
build process first. Stop if provenance or integrity is uncertain,
or a checksum differs. Do not bypass the warning.

2. After verification, drag Polaris into the Applications folder on
the right, then try opening it normally.

3. If only developer verification blocks it and you trust the verified
build, use macOS System Settings → Privacy & Security → Open Anyway
if available. Read and confirm the system prompts. The interface
may vary by macOS version.

If macOS reports damage or malware, or opening still fails, stop.
Obtain and verify a fresh copy from the official source or ask the
project maintainers for help. Do not clear quarantine attributes or
disable system security protections to force it open. Verify the file
again after each manual replacement.

[README First.txt](packaging/macos-dmg-open-guide.txt) · [Apple Support](https://support.apple.com/en-us/102445)

### First install on Windows

When SmartScreen appears, choose **More info** → **Run anyway**.

## Build

See [desktop and Android builds](docs/build-and-package.en.md), [iOS / iPadOS builds](docs/ios-source-build.md), and the [mobile core and toolchain](scripts/mobile-core/README.md) for dependencies and packaging. Self-signing for iOS requires an Apple Developer Program account with Network Extension capability and matching signing profiles; a free Personal Team does not suffice.

## Architecture

```
ui/          React + Zustand + Vite + Tailwind
src-tauri/   Tauri 2 main process
crates/      domain crates (config-engine / core-supervisor / helper / updater / …)
resources/   sing-box core + libcronet (fetched at build time, not committed)
```

On desktop (Windows / macOS / Linux), the core runs as a sidecar child process and is managed over a gRPC control plane. Privileged work — starting the core for TUN and system takeover — is delegated to the Rust helpers on all three platforms; the System Proxy path, which needs no helper, is managed directly by the app-side `system-integration` crate, which also owns the rollback.

Android loads libbox into the application process and uses mobile VPN integration rather than the desktop sidecar/helper path described above.

## Documentation

| File | Contents |
|---|---|
| [docs/architecture.md](docs/architecture.md) | Current layering, runtime transactions, DNS / routing, privilege boundaries, and the criteria for splitting large files (Chinese only) |
| [docs/build-and-package.en.md](docs/build-and-package.en.md) | Build, CI, packaging invariants, updater package-selection contract |
| [docs/troubleshooting.en.md](docs/troubleshooting.en.md) | MASQUE compatibility limits, unsigned-build notes, white screen / corrupted rendering / GPU crash triage |

## Upstream

| Project | Role |
|---|---|
| [sing-box-polaris (active fork)](https://github.com/polaris-arch/sing-box-polaris) | Core fork used by Polaris; frozen source, version, and sing-box-polaris assets follow the selected build manifest |
| [sing-box (original upstream)](https://github.com/SagerNet/sing-box) | Original upstream project and technical foundation; acknowledged here |
| [Tauri 2](https://github.com/tauri-apps/tauri) | Desktop runtime |
| [cronet-go](https://github.com/SagerNet/cronet-go) | libcronet for NaiveProxy |
| [sing-box-dashboard](https://github.com/SagerNet/sing-box-dashboard) | Built-in dashboard |
| [meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat) | Rule sets and geo data (`.srs`) |

Each component remains under its author's copyright. Components integrated as subprocesses or binaries are listed in `NOTICE`; source-level dependencies linked into the artifacts (Tauri / React / several hundred Rust crates) are itemized in `THIRD-PARTY-LICENSES.md`.

## Scope and Disclaimer

Polaris is a general-purpose network proxy client and diagnostic tool. It does not provide, sell, or operate proxy nodes, subscriptions, or network services. Use it only where you comply with the laws and regulations of your jurisdiction, applicable terms of service, and the policies of the network you are on, and where you hold the necessary authorization. It must not be used for unauthorized access, for infringing on others' rights, or for any other unlawful abuse. Users are responsible for assessing the trustworthiness of their configurations, nodes, and third-party resources, and for their own conduct and its consequences.

This software is provided "as is", with no promise of network availability, anonymity, security, access to any particular service, or data integrity. TUN, system proxy, DNS, and routing changes may temporarily disrupt network connectivity; back up your configuration before any important operation. Except where mandated by applicable law, the maintainers and contributors are not liable for any direct or indirect loss arising from the use of, or inability to use, this software. This notice is not legal or other professional advice.

## License

Polaris's own source is MIT (see `LICENSE`). **The terms a built artifact ships under differ by platform:**

- **Desktop (Windows / macOS / Linux): MIT.** sing-box (GPLv3) is integrated as a sidecar child process, which under the mere-aggregation position leaves this project's license unaffected. **That position is untested in court** — see `NOTICE`.
- **Android: GPLv3 as a whole.** There, sing-box can only run as libbox loaded into the application process (the tun descriptor is reachable only through an in-process interface), so mere aggregation does not apply; the Kotlin layer is additionally ported from the GPLv3 sing-box-for-android. Taking the APK gives you GPLv3; taking this repository's MIT source files alone still gives you MIT.

Third-party components and the full reasoning are in `NOTICE`.

## Star History

<a href="https://www.star-history.com/?repos=polaris-arch%2FPolaris&type=date&legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=dark&legend=top-left" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=light&legend=top-left" />
    <img alt="Polaris Star History Chart" src="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=light&legend=top-left" />
  </picture>
</a>
