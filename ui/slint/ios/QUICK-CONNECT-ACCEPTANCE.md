# QuickControls app handoff

The [QuickControls extension](../../../app/mobile/apple/QuickControls/QuickConnection.swift) makes its existing connection attempt. If it cannot start the VPN, it opens the App with [OpenPolarisIntent](../../../app/mobile/apple/QuickControls/OpenPolarisIntent.swift). A connect request puts a receipt in the App's volatile domain and sends a notification. Opening the App alone leaves the domain empty.

The [formal UIKit scene](../../../app/mobile/apple/polaris_iOS/PolarisSceneDelegate.swift) claims [the volatile receipt](../../../crates/ios-services/ios/Sources/QuickConnectRequest.swift) once the scene is active, its privacy gate is open, and it has submitted a Metal frame. The scene switches to Home and submits the request to the [active Rust attachment](../../../app/src/slint_ios.rs). The Runtime checks the current VPN status and uses its normal explicit start path. Rust acknowledgement clears the pending receipt. Repeated requests during one start coalesce, and the next scene can reclaim an unhandled receipt.

## Check the handoff

From the repository root, run the existing receipt fixture with Node and a Swift compiler that provides Foundation. Set `SWIFTC` to the compiler path if needed.

~~~sh
node ui/slint/ios/tests/quick-connect-receipt.mjs
~~~

The driver verifies the formal project, scene, and Rust entry points. The Foundation fixture compiles the actual volatile receipt and runs the exact intent producer and scene receiver bodies. It uses an inert Rust callback to check cold and hot delivery, the privacy and frame gates, duplicate delivery, the newest pending receipt, a deferred result, scene replacement, and a fresh process. Use `--source-only` to check the formal anchors on hosts without Swift.

For AppIntent registration, visible frames, system privacy, VPN authorization and extension delivery, use a [signed build](../../../docs/ios-source-build.md) on a device. The Foundation fixture covers the handoff logic only.
