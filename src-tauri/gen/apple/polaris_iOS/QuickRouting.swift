/// `ios_quick_routing.rs`. Calls `done` exactly once with the same context.
@_silgen_name("polaris_set_routing")
private func polarisSetRouting(_ mode: UnsafePointer<CChar>, _ context: UnsafeMutableRawPointer,
                               _ done: @convention(c) (UnsafeMutableRawPointer, Bool) -> Void)

private final class Reply {
    let continuation: CheckedContinuation<Bool, Never>
    init(_ continuation: CheckedContinuation<Bool, Never>) { self.continuation = continuation }
}

/// False when the App has to be opened to finish the switch.
func setRouting(_ mode: String) async -> Bool {
    await withCheckedContinuation { continuation in
        polarisSetRouting(mode, Unmanaged.passRetained(Reply(continuation)).toOpaque()) { context, done in
            Unmanaged<Reply>.fromOpaque(context).takeRetainedValue().continuation.resume(returning: done)
        }
    }
}
