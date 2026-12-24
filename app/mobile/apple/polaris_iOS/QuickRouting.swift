private final class Reply {
    let continuation: CheckedContinuation<Bool, Never>
    init(_ continuation: CheckedContinuation<Bool, Never>) { self.continuation = continuation }
}

/// False when the App has to be opened to finish the switch.
func setRouting(_ mode: String) async -> Bool {
    await withCheckedContinuation { continuation in
        polaris_set_routing(mode, Unmanaged.passRetained(Reply(continuation)).toOpaque()) { context, done in
            Unmanaged<Reply>.fromOpaque(context).takeRetainedValue().continuation.resume(returning: done)
        }
    }
}
