import CryptoKit
import Darwin
import Foundation

// The optional C query must be exported by this extension, not another image
// with the same symbol name. This binds on-disk container identity only.
func tlsCapabilityImageMatches(_ loadedImage: String, executable: URL) -> Bool {
    URL(fileURLWithPath: loadedImage).resolvingSymlinksInPath() == executable.resolvingSymlinksInPath()
}

struct TunnelIdentity: Codable, Equatable {
    let sessionID: String
    let requestID: String
    let configDigest: String

    var fields: [String: Any] { ["sessionID": sessionID, "requestID": requestID, "configDigest": configDigest] }
}

struct TunnelStartIntentRecord: Decodable {
    let requestID: String
    let pending: Bool
    let profileIdentity: TunnelIdentity
    let runIdentity: TunnelIdentity
    let unsubmittedIdentity: TunnelIdentity?
    let predecessorReportDigest: String?
    let recoveryStartFenced: Bool?
    let legacyRecovery: Bool?
    let legacyPreviousClaim: TunnelIdentity?

    func authorizes(profile: TunnelIdentity, run: TunnelIdentity) -> Bool {
        !pending && unsubmittedIdentity == nil && recoveryStartFenced == nil &&
            (legacyRecovery == true ? predecessorReportDigest != nil : legacyRecovery == nil && legacyPreviousClaim == nil) &&
            requestID == run.requestID &&
            profileIdentity == profile && runIdentity == run
    }

    /// The host rewrote this run for the one preflight rebind: same session and
    /// request, only a new config digest, with every recovery field kept.
    func authorizesRebind(profile: TunnelIdentity, from old: TunnelIdentity, to new: TunnelIdentity) -> Bool {
        new.sessionID == old.sessionID && new.requestID == old.requestID && new.configDigest != old.configDigest &&
            authorizes(profile: profile, run: new)
    }
}

struct TunnelProviderWitness: Codable, Equatable {
    static let leafName = "provider-liveness.fifo"
    let device: UInt64
    let inode: UInt64

    /// The device number belongs to one mount and can change when the phone restarts.
    static func == (left: Self, right: Self) -> Bool { left.inode == right.inode }

    static func from(_ info: stat) -> Self? {
        guard info.st_mode & S_IFMT == S_IFIFO, info.st_nlink == 1, info.st_ino != 0 else { return nil }
        return Self(device: UInt64(UInt32(bitPattern: info.st_dev)), inode: info.st_ino)
    }

    static func at(_ path: String) -> Self? {
        var info = stat()
        return lstat(path, &info) == 0 ? from(info) : nil
    }

    func hasNoReaders(at path: String) -> Bool {
        guard Self.at(path) == self else { return false }
        let descriptor = open(path, O_WRONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC)
        if descriptor >= 0 { Darwin.close(descriptor); return false }
        return errno == ENXIO && Self.at(path) == self
    }
}

struct TunnelCleanupStages: Encodable {
    enum CoreClose: String, Encodable { case notHeld, returned, failed }
    let coreClose: CoreClose
    let nativeReset: TunnelNativeReset
}

struct TunnelNativeReset: Encodable {
    // These describe only the platform's local reset checkpoint.
    let settingsCallbackPending: Bool
    let tunCustodyUncertain: Bool

    var failure: String? {
        var reasons: [String] = []
        if settingsCallbackPending { reasons.append("the original NE settings callback has not joined") }
        if tunCustodyUncertain { reasons.append("native TUN settings or descriptor custody remains uncertain") }
        return reasons.isEmpty ? nil : "Native reset incomplete: " + reasons.joined(separator: "; ")
    }
}

struct TunnelReport: Encodable {
    let identity: TunnelIdentity?
    let generation: UInt64
    let lifecycle: String
    let runtimeStopped: Bool?
    let providerWitness: TunnelProviderWitness?
    let operationRequestID: String?
    let stopSourceGeneration: UInt64?
    let tailscaleStoreScope: String?
    let tailscaleDirectoryScope: String?
    let managedColdStoreCohort: String?
    let reloadStoreRuns: [TunnelReloadStoreRuns]?
    let stopOriginalDirectoryScope: String?
    let uncertainSettingsGeneration: UInt64?
    // Neither a nil Go instance nor NE disconnected proves resource disposal.
    let cleanupEvidence = "CleanupUnknown"
    let cleanupStages: TunnelCleanupStages?
    let cleanupError: String?
    let lastError: String?

    func write(to url: URL) throws {
        try JSONEncoder().encode(self).write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        vpnPostStatusNotification()
    }
}

/// The original CommandServer returns these roles from the exact Reload call.
/// Keep only identities; the live and terminal exports supply each row's scope.
struct TunnelReloadStoreRuns: Encodable {
    struct Run: Codable {
        let runNonce: String
        let configDigest: String
    }
    private struct Cohort: Decodable {
        let contractVersion: String
        let censusComplete: Bool
        let parent: Run
        let initialChildren: [Run]
    }

    let generation: UInt64
    let parent: Run
    let initialChildren: [Run]

    init?(generation: UInt64, document: String, inputDigest: String) {
        guard document.utf8.count <= 256 * 1024,
              let cohort = try? JSONDecoder().decode(Cohort.self, from: Data(document.utf8)),
              cohort.contractVersion == "polaris-ts-startup-cohort-v1", cohort.censusComplete,
              cohort.parent.configDigest == inputDigest else { return nil }
        self.generation = generation
        parent = cohort.parent
        initialChildren = cohort.initialChildren
    }
}

struct TunnelObservation: Encodable {
    let observationNonce: String
    let report: TunnelReport
}

struct TunnelTrafficWindow {
    struct Cursor: Decodable {
        let sourceEpoch: String
        let sequence: UInt64
    }

    struct Sample: Encodable {
        let sequence: UInt64
        let monotonicMs: UInt64
        let observedAtMs: UInt64
        let totalUpload: UInt64
        let totalDownload: UInt64
        let activeConnections: UInt32
        let reprime: Bool
    }

    struct Snapshot: Encodable {
        let sourceEpoch: String
        let nowMonotonicMs: UInt64
        let samples: [Sample]
    }

    private var sourceEpoch = UUID().uuidString
    private var samples: [Sample] = []
    private var needsBaseline = true

    // Darwin's continuous uptime remains comparable across process restart and sleep.
    static func now() -> UInt64 { clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) / 1_000_000 }

    var totals: [UInt64]? { samples.last.map { [$0.totalDownload, $0.totalUpload] } }

    mutating func markGap() { needsBaseline = true }

    mutating func record(at time: UInt64, observedAt: UInt64, upload: UInt64, download: UInt64,
                         connections: UInt32) {
        if let last = samples.last {
            guard time > last.monotonicMs else { return }
            if upload < last.totalUpload || download < last.totalDownload {
                sourceEpoch = UUID().uuidString
                samples.removeAll(keepingCapacity: true)
                needsBaseline = true
            } else {
                // A paused or delayed subscriber can deliver several callbacks in
                // one burst. Those callbacks cannot establish their own timing.
                let interval = time - last.monotonicMs
                if interval < 750 {
                    needsBaseline = true
                    return
                }
                needsBaseline = needsBaseline || interval > 2_000
            }
        }
        samples.append(Sample(sequence: (samples.last?.sequence ?? 0) + 1,
                              monotonicMs: time, observedAtMs: observedAt,
                              totalUpload: upload, totalDownload: download,
                              activeConnections: connections, reprime: needsBaseline))
        needsBaseline = false
        trim(now: time)
    }

    mutating func snapshot(now: UInt64, after: Cursor?) -> Snapshot {
        trim(now: now)
        let cutoff = now - min(now, 60_000)
        let seen = after?.sourceEpoch == sourceEpoch ? after?.sequence ?? 0 : 0
        let points = samples.last.map { $0.monotonicMs >= cutoff } == true
            ? samples.filter { $0.sequence > seen && $0.monotonicMs <= now }
            : []
        return Snapshot(sourceEpoch: sourceEpoch, nowMonotonicMs: now, samples: points)
    }

    private mutating func trim(now: UInt64) {
        let cutoff = now - min(now, 60_000)
        if let first = samples.firstIndex(where: { $0.monotonicMs >= cutoff }) {
            samples.removeFirst(max(first - 1, 0))
        } else if samples.count > 1 {
            samples.removeFirst(samples.count - 1)
        }
        // A live 1 Hz stream needs at most 62 rows. Keep a hard bound even
        // when reconnect callbacks are faster than the requested cadence.
        if samples.count > 84 { samples.removeFirst(samples.count - 84) }
    }
}

/// Admission and callback ordering only. Go work is owned by the provider's serial queue.
final class TunnelLifecycle {
    private let lock = NSLock()
    private var generation: UInt64 = 0
    private var identity: TunnelIdentity?
    private var phase = "idle"
    private var stopPending = false
    private var quarantined = false
    private var runtimeStopped: Bool?
    private var providerWitness: TunnelProviderWitness?
    private var runtimeAdmission: TunnelRuntimeAdmission?
    private var coreCloseError: String?
    private var nativeResetError: String?
    private var cleanupStages: TunnelCleanupStages?
    private var cleanupTimedOut = false
    private var lastError: String?
    private var operationRequestID: String?
    private var uncertainSettingsGeneration: UInt64?
    private var stopSourceGeneration: UInt64?
    private var tailscaleStoreScope: String?
    private var tailscaleDirectoryScope: String?
    private var managedColdStoreCohort: (generation: UInt64, document: String)?
    private var reloadStoreRuns: [TunnelReloadStoreRuns]?
    private var stopOriginalDirectoryScope: String?
    private var directoryTerminalRetained = false
    private var rebound = false
    private typealias StopObserver = (nonce: String, callback: (TunnelObservation?) -> Void)
    private var stopObservation: StopObserver?

    private struct StopPublication {
        let report: TunnelReport
        let observer: StopObserver?

        func publish(_ write: (TunnelReport) -> TunnelReport?) {
            let published = write(report)
            if let observer {
                observer.callback(published.map { TunnelObservation(observationNonce: observer.nonce, report: $0) })
            }
        }
    }

    private func takeStopPublicationLocked() -> StopPublication {
        let publication = StopPublication(report: reportLocked(), observer: stopObservation)
        stopObservation = nil
        return publication
    }

    func start(_ identity: TunnelIdentity, witness: @autoclosure () throws -> TunnelProviderWitness? = nil,
               publish: ((TunnelReport) throws -> Void)? = nil) throws -> UInt64 {
        lock.lock(); defer { lock.unlock() }
        guard !quarantined, !stopPending, phase == "idle" || phase == "stopped" else {
            throw lifecycleError("A tunnel operation is active or uncertain; a new core cannot be started")
        }
        let witness = try witness()
        let next = generation + 1
        if let publish {
            // Do not expose this run to observers or Stop before its first report commits.
            try publish(TunnelReport(identity: identity, generation: next, lifecycle: "starting",
                runtimeStopped: false, providerWitness: witness, operationRequestID: identity.requestID,
                stopSourceGeneration: nil, tailscaleStoreScope: nil, tailscaleDirectoryScope: nil,
                managedColdStoreCohort: nil, reloadStoreRuns: nil, stopOriginalDirectoryScope: nil, uncertainSettingsGeneration: nil,
                cleanupStages: nil, cleanupError: nil, lastError: nil))
        }
        generation = next
        runtimeAdmission = nil
        self.identity = identity
        providerWitness = witness
        operationRequestID = identity.requestID
        phase = "starting"
        runtimeStopped = false
        cleanupStages = nil
        cleanupTimedOut = false
        stopSourceGeneration = nil
        tailscaleStoreScope = nil
        tailscaleDirectoryScope = nil
        managedColdStoreCohort = nil
        reloadStoreRuns = nil
        stopOriginalDirectoryScope = nil
        directoryTerminalRetained = false
        rebound = false
        lastError = nil
        return generation
    }

    /// The one preflight rebind, only while this start awaits activation: the
    /// same session and request take a new config digest. A refused or failed
    /// publication keeps the old identity, and no second rebind is admitted.
    func rebind(_ token: UInt64, from old: TunnelIdentity, to new: TunnelIdentity,
                publish: (TunnelReport) throws -> Void) throws -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard generation == token, !quarantined, !stopPending, phase == "starting", runtimeAdmission == nil,
              !rebound, identity == old, new.sessionID == old.sessionID, new.requestID == old.requestID,
              new.configDigest != old.configDigest else { return false }
        rebound = true
        identity = new
        do { try publish(reportLocked()) } catch { identity = old; throw error }
        return true
    }

    func stop() -> UInt64? {
        lock.lock(); defer { lock.unlock() }
        guard !stopPending else { return nil }
        generation += 1 // invalidates any start/settings/reload receipt immediately
        runtimeAdmission = nil
        stopPending = true
        phase = "stopping"
        cleanupStages = nil
        cleanupTimedOut = false
        return generation
    }

    func reload() throws -> UInt64 {
        lock.lock(); defer { lock.unlock() }
        guard !quarantined, !stopPending, stopObservation == nil, phase == "running" else {
            throw lifecycleError("The tunnel cannot accept reload while a lifecycle operation is active or uncertain")
        }
        generation += 1
        runtimeAdmission = nil
        operationRequestID = "rpc-reload:" + UUID().uuidString
        phase = "reloadAccepted"
        return generation
    }

    func prepareStop(identity: TunnelIdentity, requestID: String, nonce: String? = nil,
                     expectedGeneration: UInt64? = nil, observation: ((TunnelObservation?) -> Void)? = nil) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard self.identity == identity, !requestID.isEmpty, !stopPending, stopObservation == nil,
              expectedGeneration == nil || generation == expectedGeneration else { return false }
        if let observation {
            guard let nonce, !nonce.isEmpty else { return false }
            stopObservation = (nonce, observation)
        }
        operationRequestID = requestID
        stopSourceGeneration = generation
        cleanupStages = nil
        // Freeze the original census before Stop, never reconstruct it from terminal data.
        stopOriginalDirectoryScope = phase == "running" && !quarantined ? tailscaleDirectoryScope : nil
        return true
    }

    /// The original serial worker alone reads the original held CommandServer.
    /// This is a scope snapshot, not a resource or writer terminal assertion.
    func retainTailscaleStoreScope(_ value: String, identity: TunnelIdentity) {
        lock.lock(); defer { lock.unlock() }
        guard self.identity == identity else { return }
        tailscaleStoreScope = value.utf8.count <= 256 * 1024 ? value : nil
    }

    func retainManagedColdStoreCohort(_ document: String, identity: TunnelIdentity, token: UInt64) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard generation == token, self.identity == identity, phase == "starting",
              !quarantined, !stopPending, managedColdStoreCohort == nil, runtimeAdmission != nil,
              (1...256 * 1024).contains(document.utf8.count) else { return false }
        managedColdStoreCohort = (token, document)
        return true
    }

    func retainReloadStoreRuns(_ runs: TunnelReloadStoreRuns?, identity: TunnelIdentity, token: UInt64) {
        lock.lock(); defer { lock.unlock() }
        guard generation == token, self.identity == identity, phase == "reloadAccepted",
              !quarantined, !stopPending, runtimeAdmission != nil else { return }
        // A supported export that could not be decoded must not look like
        // an older Core that never supplied typed Reload evidence.
        if reloadStoreRuns == nil { reloadStoreRuns = [] }
        if let runs, runs.generation == token { reloadStoreRuns?.append(runs) }
    }

    /// The original worker owns this export. Terminal data is write-once for
    /// this Stop; late retries cannot replace Unknown with an invented success.
    func retainTailscaleDirectoryScope(_ value: String, identity: TunnelIdentity, terminal: Bool = false) {
        lock.lock(); defer { lock.unlock() }
        guard self.identity == identity else { return }
        if terminal {
            guard stopPending, !directoryTerminalRetained else { return }
            directoryTerminalRetained = true
        } else {
            guard !stopPending, stopObservation == nil,
                  phase == "starting" || phase == "running" || phase == "reloadAccepted" else { return }
        }
        tailscaleDirectoryScope = value.utf8.count <= 256 * 1024 ? value : nil
    }

    func currentGeneration() -> UInt64 { lock.lock(); defer { lock.unlock() }; return generation }

    func accepts(_ token: UInt64) -> Bool {
        lock.lock(); defer { lock.unlock() }
        return generation == token && !quarantined && !stopPending
    }

    func admitsTraffic(identity expected: TunnelIdentity, generation token: UInt64) -> Bool {
        lock.lock(); defer { lock.unlock() }
        return identity == expected && generation == token && phase == "running"
            && runtimeStopped == false && !quarantined && !stopPending && stopSourceGeneration == nil
    }

    /// Publish local settings only while this generation is still accepted.
    /// The callback must be synchronous, local state only, and must not reenter
    /// lifecycle methods or perform NE/Go calls while this lock is held.
    func publishSettings(_ token: UInt64, publication: () -> Bool) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard generation == token && !quarantined && !stopPending else { return false }
        return publication()
    }

    /// Bind post-Start protocol/instance evidence to this generation before ready publication.
    func admitRuntimeProtocol(_ token: UInt64, admission: TunnelRuntimeAdmission) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard generation == token, !quarantined, !stopPending,
              phase == "starting" || phase == "reloadAccepted" else { return false }
        runtimeAdmission = admission
        return true
    }

    // The provider calls this and timeoutStop on the same serial deadlines queue.
    func finishStop(_ token: UInt64, cleanup: TunnelCleanupStages, completion: TunnelCompletion<Void>,
                    publish: @escaping (TunnelReport) -> TunnelReport?) {
        if !completion.finish((), before: {
            self.complete(token, phase: "stopped", stopped: true, cleanup: cleanup, beforeObservation: publish)
        }) {
            // The original worker has now drained. Keep diagnostics and leave its
            // already delivered timeout receipt uncertain.
            complete(token, phase: "stopped", stopped: nil, beforeObservation: publish)
        }
    }

    func timeoutStop(_ token: UInt64, _ message: String, publish: (TunnelReport) -> TunnelReport?) {
        lock.lock()
        guard generation == token, stopPending else { lock.unlock(); return }
        recordTimeoutLocked(message)
        let publication = takeStopPublicationLocked()
        // Continue blocking a new Stop until the original close/reset joins.
        lock.unlock()
        publication.publish(publish)
    }

    @discardableResult
    func complete(_ token: UInt64, phase: String, stopped: Bool?, error: String? = nil,
                  cleanup: TunnelCleanupStages? = nil, beforeObservation: ((TunnelReport) -> TunnelReport?)? = nil) -> Bool {
        lock.lock()
        guard generation == token else { lock.unlock(); return false }
        // The acceptance check and ready publication are atomic with Stop/timeout.
        if phase == "running" && (quarantined || stopPending || runtimeAdmission == nil) {
            lock.unlock(); return false
        }
        if phase == "stopped" {
            guard stopPending else { lock.unlock(); return false }
            // Diagnostics belong only to a Stop prepared from its exact predecessor.
            if !cleanupTimedOut, stopSourceGeneration == token - 1 {
                cleanupStages = cleanup
            }
            stopPending = false
        }
        self.phase = quarantined ? "uncertain" : phase
        runtimeStopped = stopped
        if let error { lastError = error }
        let publication = phase == "stopped" ? takeStopPublicationLocked() : nil
        lock.unlock()
        publication?.publish(beforeObservation ?? { $0 })
        return true
    }

    @discardableResult
    func timeout(_ token: UInt64, _ message: String, expectedPhase: String? = nil) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard generation == token, expectedPhase == nil || phase == expectedPhase else { return false }
        recordTimeoutLocked(message)
        return true
    }

    private func recordTimeoutLocked(_ message: String) {
        quarantined = true
        phase = "uncertain"
        runtimeStopped = nil
        lastError = message
        cleanupTimedOut = true
        cleanupStages = nil
    }

    /// Once NE accepted a settings request, its OS effect can outlive the
    /// submitting generation. A superseding stop cannot dismiss that uncertainty.
    func settingsUncertain(_ submittedGeneration: UInt64, _ message: String) {
        lock.lock(); defer { lock.unlock() }
        quarantined = true
        phase = "uncertain"
        runtimeStopped = nil
        uncertainSettingsGeneration = submittedGeneration
        lastError = message
    }

    func retainCleanupFailure(coreClose: String? = nil, nativeReset: String? = nil) {
        lock.lock(); defer { lock.unlock() }
        coreCloseError = coreCloseError ?? coreClose
        nativeResetError = nativeResetError ?? nativeReset
        quarantined = true
    }

    func report() -> TunnelReport {
        lock.lock(); defer { lock.unlock() }
        return reportLocked()
    }

    func report(matching expected: TunnelReport) -> TunnelReport? {
        lock.lock(); defer { lock.unlock() }
        guard generation == expected.generation, identity == expected.identity,
              operationRequestID == expected.operationRequestID else { return nil }
        return reportLocked()
    }

    /// Identity check and report generation share the same lock acquisition;
    /// neither a prior file nor a later generation can satisfy this observation.
    func observeSession(identity expected: TunnelIdentity, nonce: String, expectedGeneration: UInt64? = nil) -> TunnelObservation? {
        lock.lock(); defer { lock.unlock() }
        guard !nonce.isEmpty, identity == expected,
              expectedGeneration == nil || generation == expectedGeneration else { return nil }
        return TunnelObservation(observationNonce: nonce, report: reportLocked())
    }

    private func reportLocked() -> TunnelReport {
        let errors = [coreCloseError, nativeResetError].compactMap { $0 }
        return TunnelReport(identity: identity, generation: generation, lifecycle: phase,
                            runtimeStopped: runtimeStopped, providerWitness: providerWitness, operationRequestID: operationRequestID,
                            stopSourceGeneration: stopSourceGeneration, tailscaleStoreScope: tailscaleStoreScope,
                            tailscaleDirectoryScope: tailscaleDirectoryScope,
                            managedColdStoreCohort: managedColdStoreCohort?.generation == generation ? managedColdStoreCohort?.document : nil,
                            reloadStoreRuns: reloadStoreRuns,
                            stopOriginalDirectoryScope: directoryTerminalRetained ? stopOriginalDirectoryScope : nil,
                            uncertainSettingsGeneration: uncertainSettingsGeneration,
                            cleanupStages: cleanupStages,
                            cleanupError: errors.isEmpty ? nil : errors.joined(separator: "; "), lastError: lastError)
    }
}

/// Watchdogs and normal callbacks race, but only one may complete a NE request.
final class TunnelCompletion<Value> {
    private let lock = NSLock()
    private var callback: ((Value) -> Void)?
    init(_ callback: @escaping (Value) -> Void) { self.callback = callback }
    @discardableResult
    func finish(_ value: Value, before: (() -> Void)? = nil) -> Bool {
        lock.lock()
        let callback = self.callback
        self.callback = nil
        lock.unlock()
        if callback != nil { before?() }
        callback?(value)
        return callback != nil
    }
}

/// A timed out network-settings callback cannot publish into a later session.
final class TunnelSettingsCompletion {
    private let lock = NSLock()
    private let done = DispatchSemaphore(value: 0)
    private var pending = true
    private var error: Error?
    private var waitTimedOut = false
    var timedOut: Bool { lock.lock(); defer { lock.unlock() }; return waitTimedOut }
    var callbackPending: Bool { lock.lock(); defer { lock.unlock() }; return pending }
    @discardableResult
    func finish(_ error: Error?) -> Bool {
        lock.lock()
        guard pending else { lock.unlock(); return false }
        pending = false
        self.error = error
        lock.unlock()
        done.signal()
        return true
    }
    func wait(seconds: Double) throws {
        lock.lock(); let alreadyFinished = !pending; let previousError = error; lock.unlock()
        if alreadyFinished {
            if let previousError { throw previousError }
            return
        }
        if done.wait(timeout: .now() + seconds) != .success {
            lock.lock()
            if pending {
                waitTimedOut = true
                lock.unlock()
                // The waiter has ended, but the actual NE callback still owns
                // this request. Only finish() may settle callback ownership.
                throw TunnelSettingsTimeout()
            }
            lock.unlock()
        }
        lock.lock(); let error = self.error; lock.unlock()
        if let error { throw error }
    }
}

struct TunnelSettingsTimeout: LocalizedError {
    var errorDescription: String? { "Applying tunnel settings timed out; system settings may still change" }
}

private func lifecycleError(_ message: String) -> NSError {
    NSError(domain: "PolarisPacketTunnel", code: 1, userInfo: [NSLocalizedDescriptionKey: message])
}

/// Observed protocol metadata is not artifact provenance or a compiled expected manifest.
/// Existing source/carrier receipts remain the source identity boundary.
struct TunnelRuntimeAdmission {
    struct Identity {
        let incarnation: String
        let appliedRevision: String
        let effectiveDigest: String
    }
    let manifestDigest: String
    let identity: Identity?
    let controlRevision: String
    let unsupportedPaths: [String]

    private struct Document: Decodable {
        let contract_version: UInt32
        let connected_hot_enabled: Bool?
        let implementation_manifest_digest: String
        let active: Active?
        let fields: [Field]
        let control_revision: String?
    }
    private struct Active: Decodable {
        let incarnation: String?
        let applied_revision: String?
        let effective_digest: String?
    }
    private struct Field: Decodable {
        let effective_path: String?
        let variant: String?
        let platform_build: String?
        let adapter_version: String?
        let update_class: String?
        let conditions: [String]?
    }

    private static let methods = ["GetRuntimeCapabilities", "PlanRuntimeConfig", "ApplyRuntimeConfig",
        "GetRuntimeConfigStatus", "RetryRuntimePersistence", "AcknowledgeRuntimePersistence"]

    private static func isDigest(_ value: String) -> Bool {
        value.utf8.count == 64 && value.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }

    /// protojson encodes uint64 as decimal strings and omits zero. Never use NSNumber/Double.
    private static func uint64(_ encoded: String?) throws -> String {
        let value = encoded ?? "0"
        let max = "18446744073709551615"
        guard !value.isEmpty, value.utf8.count <= 20,
              value.utf8.allSatisfy({ (48...57).contains($0) }),
              value == "0" || value.first != "0",
              value.utf8.count < 20 || value <= max else { throw lifecycleError("Invalid runtime integer") }
        return value
    }

    static func decode(_ document: String, platform: String) throws -> TunnelRuntimeAdmission {
        guard (1...(1024 * 1024)).contains(document.utf8.count) else { throw lifecycleError("Runtime capabilities exceed budget") }
        let value = try JSONDecoder().decode(Document.self, from: Data(document.utf8))
        let protocols = value.fields.filter { $0.effective_path == "runtime.protocol" }
        guard value.contract_version == 1, isDigest(value.implementation_manifest_digest),
              protocols.count == 1, let entry = protocols.first,
              entry.variant == "polaris-daily-runtime-v1", entry.adapter_version == "1",
              entry.platform_build == platform, entry.conditions == methods,
              entry.update_class == nil || entry.update_class == "RUNTIME_UPDATE_UNSPECIFIED" else {
            throw lifecycleError("Runtime protocol mismatch")
        }
        var startedUnsupported = false
        var unsupported: [String] = []
        for reason in value.fields where reason.effective_path == "runtime.instance" {
            let paths = reason.conditions ?? []
            switch reason.variant {
            case "OWNER_PERSISTENCE_UNBOUND":
                guard paths == ["runtime.persistence"] else { throw lifecycleError("Invalid runtime persistence warning") }
            case "RUNTIME_STARTED_UNSUPPORTED":
                guard !startedUnsupported, paths == ["runtime"] else { throw lifecycleError("Invalid unsupported runtime lifecycle") }
                startedUnsupported = true
            case "PENDING_ADAPTER":
                guard paths.count == 1, let path = paths.first,
                      !path.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, path != "runtime" else {
                    throw lifecycleError("Missing unsupported runtime graph path")
                }
                unsupported.append(path)
            default:
                // Starting/stopped/unavailable/unknown instance states are not native ready.
                throw lifecycleError("Runtime instance is not ready")
            }
        }
        let incarnation = value.active?.incarnation ?? ""
        let revision = try uint64(value.active?.applied_revision)
        let effective = value.active?.effective_digest ?? ""
        let identity: Identity?
        if value.connected_hot_enabled ?? false {
            guard !startedUnsupported, unsupported.isEmpty,
                  !incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                  incarnation.utf8.count <= 256, revision != "0", isDigest(effective) else {
                throw lifecycleError("Runtime ready identity is invalid")
            }
            identity = Identity(incarnation: incarnation, appliedRevision: revision, effectiveDigest: effective)
        } else {
            guard startedUnsupported, !unsupported.isEmpty, incarnation.isEmpty,
                  revision == "0", effective.isEmpty else { throw lifecycleError("Runtime readiness is unproved") }
            identity = nil
        }
        // Full-schema support and unknown build-tag metadata never disable a live supported graph.
        return TunnelRuntimeAdmission(manifestDigest: value.implementation_manifest_digest, identity: identity,
            controlRevision: try uint64(value.control_revision), unsupportedPaths: unsupported)
    }
}

struct TunnelMeasurementBinding: Codable {
    let targetsDigest: String
    let targets: [String: String]
    let blocksExit: Bool

    var isValid: Bool {
        targetsDigest.utf8.count == 64 &&
        targetsDigest.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) } &&
        targets.count <= 4096 && targets.allSatisfy {
            (1...512).contains($0.key.utf8.count) && (1...512).contains($0.value.utf8.count)
        }
    }
}

struct TunnelMeasurementCapture: Codable {
    static let maximumBytes = 128 * 1024
    let savedDigest: String
    let targets: [String: String]
    let targetsDigest: String?
    let blocksExit: Bool?
    let apiPort: UInt16
    let probePort: UInt16
    let probePoolPorts: [UInt16]?
    let networkCanary: TunnelObservedCanary?

    var binding: TunnelMeasurementBinding? {
        guard let targetsDigest, let blocksExit else { return nil }
        return TunnelMeasurementBinding(targetsDigest: targetsDigest, targets: targets, blocksExit: blocksExit)
    }

    static func decode(_ json: String?) -> Self? {
        guard let json, json.utf8.count <= maximumBytes,
              let value = try? JSONDecoder().decode(Self.self, from: Data(json.utf8)),
              (value.targetsDigest == nil) == (value.blocksExit == nil),
              TunnelMeasurementBinding(targetsDigest: value.savedDigest, targets: value.targets, blocksExit: false).isValid,
              value.binding?.isValid != false, value.apiPort != 0, value.probePort != 0,
              value.apiPort != value.probePort else { return nil }
        return value
    }
}

struct TunnelObservedCanary: Codable {
    let port: UInt16
    let mappingDigest: String?
    let conditionsDigest: String?

    /// The exact graph bytes have already been checked against Core's active digest.
    static func fromActiveGraph(_ bytes: Data) -> Self? {
        let tag = "np-probe-in"
        guard bytes.count <= 16 * 1024 * 1024, bytes.range(of: Data(tag.utf8)) != nil,
              let graph = (try? JSONSerialization.jsonObject(with: bytes)) as? [String: Any],
              let inbounds = graph["inbounds"] as? [[String: Any]],
              let route = graph["route"] as? [String: Any], let routes = route["rules"] as? [[String: Any]],
              let dns = graph["dns"] as? [String: Any], let dnsRules = dns["rules"] as? [[String: Any]]
        else { return nil }
        func strings(_ value: Any?) -> [String]? {
            (value as? [String]) ?? (value as? String).map { [$0] }
        }
        let listeners = inbounds.filter { ($0["tag"] as? String) == tag }
        guard listeners.count == 1, let listener = listeners.first,
              listener["type"] as? String == "direct", listener["listen"] as? String == "127.0.0.1",
              strings(listener["network"]) == ["udp"],
              let value = listener["listen_port"] as? Int, let port = UInt16(exactly: value), port != 0,
              routes.filter({ strings($0["inbound"])?.contains(tag) == true }).count == 1,
              routes.contains(where: { $0.count == 2 && strings($0["inbound"]) == [tag] && $0["action"] as? String == "hijack-dns" })
        else { return nil }
        let rules = dnsRules.filter { strings($0["inbound"])?.contains(tag) == true }
        guard rules.count >= 3, rules.count % 2 == 1,
              let last = rules.last, last.count == 3, strings(last["inbound"]) == [tag],
              last["action"] as? String == "predefined", last["rcode"] as? String == "REFUSED"
        else { return nil }
        var conditions = Data()
        for ordinal in 0..<(rules.count / 2) {
            let domain = "p\(ordinal).np-canary.polaris.invalid"
            let positive = rules[ordinal * 2]
            let fallback = rules[ordinal * 2 + 1]
            for rule in [positive, fallback] {
                guard strings(rule["inbound"]) == [tag], strings(rule["domain"]) == [domain],
                      strings(rule["query_type"]) == ["A"], rule["action"] as? String == "predefined"
                else { return nil }
            }
            guard positive.count == 7, fallback.count == 5,
                  positive["rcode"] as? String == "NOERROR", fallback["rcode"] as? String == "SERVFAIL",
                  let answers = strings(positive["answer"]), answers.count == 1,
                  let answer = answers.first?.split(whereSeparator: \.isWhitespace),
                  answer.last == "127.0.0.1", answer.suffix(3) == ["IN", "A", "127.0.0.1"],
                  answer.first == "\(domain).", answer.count == 4 || (answer.count == 5 && UInt32(answer[1]) != nil),
                  let ssids = strings(positive["wifi_ssid"]), !ssids.isEmpty
            else { return nil }
            let names = ssids.map { Data($0.utf8) }.sorted { $0.lexicographicallyPrecedes($1) }
            guard Set(names).count == names.count else { return nil }
            for name in names {
                guard (1...32).contains(name.count) else { return nil }
                conditions.append(UInt8(name.count))
                conditions.append(name)
            }
            conditions.append(0)
        }
        return Self(port: port, mappingDigest: nil,
            conditionsDigest: SHA256.hash(data: conditions).map { String(format: "%02x", $0) }.joined())
    }
}

/// Only the loopback read ports of the exact graph accepted by the provider
/// leave the extension. The graph contents and fingerprint stay in-process.
struct TunnelHotMeasurement {
    let apiPort: UInt16
    let probePort: UInt16
    /// `probe-in-k` ports in slot order. Nil leaves only the current exit measurable.
    let probePoolPorts: [UInt16]?
    let bindingFingerprint: SHA256.Digest?

    private struct Graph: Decodable {
        struct Entry: Decodable {
            let type: String?
            let tag: String?
            let listen: String?
            let listen_port: UInt16?
        }
        let services: [Entry]?
        let inbounds: [Entry]?
    }

    static func decode(_ bytes: String) -> Self? {
        guard bytes.utf8.count <= 16 * 1024 * 1024 else { return nil }
        return decode(Data(bytes.utf8))
    }

    static func decode(_ bytes: Data) -> Self? {
        guard bytes.count <= 16 * 1024 * 1024,
              let graph = try? JSONDecoder().decode(Graph.self, from: bytes) else { return nil }
        let ports = graph.services?.filter { $0.type == "api" && $0.listen == "127.0.0.1" }
        let probes = graph.inbounds?.filter { $0.type == "http" && $0.tag == "probe-proxy-in" && $0.listen == "127.0.0.1" }
        guard ports?.count == 1, probes?.count == 1,
              let api = ports?.first?.listen_port, let probe = probes?.first?.listen_port,
              api != 0, probe != 0, api != probe
        else { return nil }
        let binding = bytes.count <= TunnelMeasurementCapture.maximumBytes ? fingerprint(bytes) : nil
        return Self(apiPort: api, probePort: probe,
            probePoolPorts: poolPorts(graph.inbounds ?? [], besides: [api, probe]), bindingFingerprint: binding)
    }

    private static func poolPorts(_ inbounds: [Graph.Entry], besides reserved: [UInt16]) -> [UInt16]? {
        let prefix = "probe-in-"
        let slots = inbounds.compactMap { entry -> (slot: Int, port: UInt16)? in
            guard entry.type == "http", entry.listen == "127.0.0.1",
                  let port = entry.listen_port, port != 0,
                  let tag = entry.tag, tag.hasPrefix(prefix), let slot = Int(tag.dropFirst(prefix.count))
            else { return nil }
            return (slot, port)
        }.sorted { $0.slot < $1.slot }
        let ports = slots.map { $0.port }
        // Slot k is also the index of probe-selector-k, so a gap cannot be closed up.
        guard !ports.isEmpty, slots.map({ $0.slot }) == Array(0..<slots.count),
              Set(ports + reserved).count == ports.count + reserved.count else { return nil }
        return ports
    }

    static func attestedBoot(_ formatted: String, effectiveDigest: String) -> Self? {
        guard formatted.utf8.count <= TunnelMeasurementCapture.maximumBytes else { return nil }
        // Go FormatConfig indents the encoder's bytes. Remove only JSON
        // whitespace outside strings so order and escape sequences are intact.
        var compact = Data()
        var quoted = false
        var escaped = false
        for byte in formatted.utf8 {
            if quoted {
                compact.append(byte)
                if escaped { escaped = false }
                else if byte == 92 { escaped = true }
                else if byte == 34 { quoted = false }
            } else if byte != 9 && byte != 10 && byte != 13 && byte != 32 {
                compact.append(byte)
                if byte == 34 { quoted = true }
            }
        }
        guard !quoted, SHA256.hash(data: compact).map({ String(format: "%02x", $0) }).joined() == effectiveDigest
        else { return nil }
        return decode(compact)
    }

    private static func fingerprint(_ bytes: Data) -> SHA256.Digest? {
        guard let graph = try? JSONSerialization.jsonObject(with: bytes) as? [String: Any],
              let outbounds = graph["outbounds"] as? [[String: Any]],
              let route = graph["route"] as? [String: Any],
              let rules = route["rules"] as? [[String: Any]],
              let probeIndex = rules.firstIndex(where: {
                  ($0["inbound"] as? String) == "probe-proxy-in" ||
                  ($0["inbound"] as? [String]) == ["probe-proxy-in"]
              }) else { return nil }
        let endpoints = graph["endpoints"] ?? []
        // Earlier route rules can change how the loopback probe reaches the
        // selector. A reused name alone cannot attest the previous node.
        let concreteOutbounds = outbounds.filter { entry in
            let kind = entry["type"] as? String
            return kind != "selector" && kind != "urltest"
        }
        let projection: [Any] = [concreteOutbounds, endpoints, Array(rules[...probeIndex])]
        guard let canonical = try? JSONSerialization.data(withJSONObject: projection, options: [.sortedKeys])
        else { return nil }
        return SHA256.hash(data: canonical)
    }
}


/// Owns a native custody duplicate, never the provider's original utun socket.
/// FileDescriptor lends this held descriptor to Core, which owns another dup.
final class TunnelNativeTunFile {
    let descriptor: Int32
    private let lock = NSLock()
    private var closed = false
    private let check: () throws -> Void
    private let dispose: () throws -> Void
    init(_ descriptor: Int32, check: @escaping () throws -> Void, dispose: @escaping () throws -> Void) {
        self.descriptor = descriptor; self.check = check; self.dispose = dispose
    }
    func validate() throws {
        lock.lock(); defer { lock.unlock() }
        guard !closed, descriptor >= 0 else { throw lifecycleError("Native TUN custody descriptor is closed") }
        try check()
    }
    func close() throws {
        lock.lock(); defer { lock.unlock() }
        if closed { return }
        // A failed close is sticky. Never retry a possibly reused FD number.
        closed = true
        try dispose()
    }
}

/// Header-independent native transaction state. The real binding supplies NE
/// apply and descriptor custody; tests exercise these same ownership decisions.
/// Lock order: operation -> access. No external call occurs under access.
final class TunnelNativeTunOwner<Settings: AnyObject> {
    final class Session {
        let ownerID: String
        let token: UInt64
        let operationID = UUID()
        fileprivate let issuer: NSObject
        fileprivate var previous: Session?
        let published: () -> Bool
        fileprivate var network: Settings
        fileprivate var snapshot: Settings?
        fileprivate var file: TunnelNativeTunFile?
        fileprivate var retainedFiles: [TunnelNativeTunFile] = []
        fileprivate var phase = "allocated"
        fileprivate var attempted = false
        fileprivate var failure: Error?
        fileprivate init(_ ownerID: String, issuer: NSObject, token: UInt64, network: Settings, snapshot: Settings?,
                         previous: Session?, published: @escaping () -> Bool) {
            self.ownerID = ownerID; self.issuer = issuer; self.token = token; self.network = network
            self.snapshot = snapshot; self.previous = previous; self.published = published
        }
    }
    private let operation = NSLock()
    private let access = NSLock()
    private let issuer = NSObject() // Held provider-local identity, never a publication/readiness bit.
    private var current: Session?
    private var pending: Session?
    private var lastEffect: Session?
    private var revoked = false
    private var debt: Error?

    // Receipt reads are Core-owned atomic reads, not callbacks into native code.
    private func observePublicationLocked() {
        if let pending, current === pending, pending.phase == "prepared", pending.published() {
            self.pending = nil
            pending.previous = nil; pending.snapshot = nil
        }
    }
    var blocksSettingsChanges: Bool {
        access.lock(); defer { access.unlock() }
        observePublicationLocked()
        return revoked || debt != nil || pending != nil || (current != nil && !current!.published())
    }
    var settingsArePublished: Bool {
        access.lock(); defer { access.unlock() }
        observePublicationLocked()
        return !revoked && debt == nil && pending == nil && (current == nil || current!.published())
    }
    var hasSessions: Bool {
        access.lock(); defer { access.unlock() }
        return current != nil || pending != nil || debt != nil
    }
    func revoke() { access.lock(); revoked = true; access.unlock() }
    func noteCurrentSettings(_ network: Settings) {
        access.lock(); defer { access.unlock() }
        observePublicationLocked()
        if pending == nil, debt == nil, !revoked { current?.network = network }
    }
    func allocate(_ ownerID: String, token: UInt64, network: Settings, snapshot: Settings?,
                  previous: Session?, published: @escaping () -> Bool) throws -> Session {
        access.lock(); defer { access.unlock() }
        observePublicationLocked()
        // Core suspends/joins the exact previous physical before NewSession.
        // Its reversible Published bit may already be false without any native
        // getter ever observing true. The exact prepared previous is the lease
        // transfer authority; allocated/preparing/failed/foreign owners are not.
        let transfersCurrentLease = pending != nil && pending === current && current === previous
            && previous?.phase == "prepared"
        guard !ownerID.isEmpty, !revoked, debt == nil, pending == nil || transfersCurrentLease,
              current === previous, ownerID != previous?.ownerID,
              previous == nil || (previous!.issuer === issuer && previous!.phase == "prepared") else {
            throw lifecycleError("Native TUN allocation has a stale owner or settings lease")
        }
        if transfersCurrentLease {
            previous?.previous = nil; previous?.snapshot = nil
        }
        let result = Session(ownerID, issuer: issuer, token: token, network: network, snapshot: snapshot,
                             previous: previous, published: published)
        pending = result
        return result // Allocation reserves custody, but has no native effects.
    }
    private func beginOperation() throws {
        guard operation.try() else { throw lifecycleError("Native TUN operation is still owned by its caller") }
    }
    private func admit(_ session: Session, accepts: (UInt64) -> Bool) throws {
        access.lock()
        // A failed allocation or no-effect Abort may leave this exact old
        // current suspended with no pending candidate. Core must be able to
        // Validate/rebuild it even if a prior getter released its old lease.
        let resumesCurrentLease = pending == nil && current === session && session.phase == "prepared"
        let ownsLease = pending === session || resumesCurrentLease
        let valid = session.issuer === issuer && !revoked && debt == nil && ownsLease
        if valid && resumesCurrentLease { pending = session }
        access.unlock()
        guard valid, accepts(session.token) else { throw lifecycleError("Native TUN provider or transaction was revoked") }
    }
    private func retainDebt(_ session: Session, _ error: Error) {
        access.lock(); debt = debt ?? error; session.failure = session.failure ?? error; access.unlock()
    }
    func prepare(_ session: Session, accepts: (UInt64) -> Bool,
                 apply: (Settings?, UInt64) throws -> Void,
                 acquire: () throws -> TunnelNativeTunFile, cache: (Settings?) -> Void) throws {
        try beginOperation(); defer { operation.unlock() }
        try admit(session, accepts: accepts)
        access.lock()
        guard session.phase == "allocated" else { access.unlock(); throw lifecycleError("Native TUN prepare cannot be repeated") }
        session.phase = "preparing"; session.attempted = true; lastEffect = session
        access.unlock()
        do {
            // Core has already joined the previous reader and its duplicate.
            // Drop our old duplicate too: libbox's upstream utun lookup scans
            // process FDs, and an old custody dup must not masquerade as the
            // provider's actual post-apply socket. The provider original stays open.
            if let previous = session.previous, let old = previous.file {
                access.lock(); session.retainedFiles.append(old); access.unlock()
                do { try old.close() } catch { retainDebt(session, error); throw error }
                access.lock(); previous.file = nil; access.unlock()
            }
            try apply(session.network, session.token)
            let file = try acquire()
            // Retain the real descriptor before any further failure can occur.
            access.lock(); session.file = file; access.unlock()
            try admit(session, accepts: accepts)
            cache(session.network)
            access.lock(); current = session; session.phase = "prepared"; access.unlock()
        } catch {
            access.lock(); session.phase = "failed"; session.failure = error; access.unlock()
            if error is TunnelSettingsTimeout || !accepts(session.token) { retainDebt(session, error) }
            throw error
        }
    }
    func descriptor(_ session: Session, accepts: (UInt64) -> Bool) -> Int32 {
        guard operation.try() else { return -1 }
        defer { operation.unlock() }
        access.lock()
        let valid = !revoked && debt == nil && current === session && (session.phase == "prepared" || session.phase == "restored")
        let file = session.file
        access.unlock()
        guard valid, accepts(session.token), let file, (try? file.validate()) != nil else { return -1 }
        return file.descriptor
    }
    func validate(_ session: Session, accepts: (UInt64) -> Bool) throws {
        try beginOperation(); defer { operation.unlock() }
        try admit(session, accepts: accepts)
        access.lock(); let valid = current === session && (session.phase == "prepared" || session.phase == "restored"); let file = session.file; access.unlock()
        guard valid, let file else { throw lifecycleError("Native TUN prepare has no current descriptor") }
        try file.validate()
        try admit(session, accepts: accepts)
        access.lock(); session.phase = "prepared"; access.unlock()
        // pending keeps the settings lease until Published is observed, Abort,
        // or Retire. Validation never publishes native readiness.
    }
    func abort(_ session: Session, accepts: (UInt64) -> Bool,
               apply: (Settings?, UInt64) throws -> Void,
               acquire: () throws -> TunnelNativeTunFile, cache: (Settings?) -> Void) throws {
        try beginOperation(); defer { operation.unlock() }
        access.lock()
        guard session.issuer === issuer else { access.unlock(); throw lifecycleError("Native TUN abort belongs to another provider") }
        if session.phase == "aborted" { access.unlock(); return }
        let attempted = session.attempted
        let eligible = debt == nil && pending === session && !session.published() && (!attempted || lastEffect === session)
        access.unlock()
        guard eligible else { throw lifecycleError("Native TUN abort does not own the current settings effect") }
        do {
            if attempted {
                try admit(session, accepts: accepts)
                // Candidate Core cleanup has joined before Abort. Release its
                // native duplicate before restoring and locating provider utun,
                // so the candidate socket cannot contaminate that scan either.
                if let candidate = session.file {
                    access.lock(); session.retainedFiles.append(candidate); access.unlock()
                    try candidate.close()
                    access.lock(); session.file = nil; access.unlock()
                }
                try apply(session.snapshot, session.token)
                var restored: TunnelNativeTunFile?
                if session.previous != nil { restored = try acquire() }
                // Core joined the old reader before Prepare. Its old custody
                // duplicate is replaced only after restoration actually returns.
                if let previous = session.previous {
                    access.lock()
                    let old = previous.file; previous.file = restored
                    if let old { session.retainedFiles.append(old) }
                    access.unlock()
                    try old?.close()
                }
                try admit(session, accepts: accepts)
                cache(session.snapshot)
            }
            try session.file?.close()
            access.lock()
            current = session.previous; lastEffect = session.previous
            session.phase = "aborted"
            if attempted, let previous = session.previous {
                previous.phase = "restored"
                pending = previous // Keep the lease through validation until Core republishes the rebuilt old physical.
            } else { pending = nil }
            session.previous = nil; session.snapshot = nil
            access.unlock()
        } catch { retainDebt(session, error); throw error }
    }
    func retire(_ session: Session, accepts: (UInt64) -> Bool,
                apply: (Settings?, UInt64) throws -> Void, cache: (Settings?) -> Void) throws {
        try beginOperation(); defer { operation.unlock() }
        access.lock()
        guard session.issuer === issuer else { access.unlock(); throw lifecycleError("Native TUN retirement belongs to another provider") }
        if session.phase == "retired" || session.phase == "aborted" { access.unlock(); return }
        observePublicationLocked()
        let isCurrent = current === session
        let isRevoked = revoked
        let rollbackStillNeedsOwner = pending?.previous === session && pending?.published() == false
        // Core invokes Retire only from its private WasPublished history, after
        // joining readers/duplicates. Current Published=false is expected after
        // Suspend/Stop and cannot revoke that exact prepared owner's cleanup.
        // This trusts the original Core method schedule, not native readiness.
        let preparedCurrent = isCurrent && (session.phase == "prepared" || session.phase == "restored")
        let preparedPredecessor = pending !== session && session.phase == "prepared"
        let noEffectAllocation = pending === session && !session.attempted
        let eligible = debt == nil && !rollbackStillNeedsOwner
            && (preparedCurrent || preparedPredecessor || noEffectAllocation)
        access.unlock()
        guard eligible else { throw lifecycleError("Native TUN retirement still has an unapplied or uncertain owner") }
        do {
            if isCurrent && !isRevoked && accepts(session.token) {
                try apply(nil, session.token)
                cache(nil)
            }
            // If Stop revoked the provider, NE's existing stop lifecycle owns
            // clearing OS settings. This releases only our custody duplicate;
            // it does not assert that NE cleanup or a callback has joined.
            try session.file?.close()
            access.lock()
            if current === session { current = nil; lastEffect = nil }
            if pending === session { pending = nil }
            session.phase = "retired"; session.previous = nil; session.snapshot = nil
            access.unlock()
        } catch { retainDebt(session, error); throw error }
    }
}
