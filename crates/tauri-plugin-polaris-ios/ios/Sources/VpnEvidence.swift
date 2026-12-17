import CoreFoundation
import CryptoKit
import Darwin
import Foundation
import Network
#if os(iOS)
import LocalAuthentication
import Security
import WidgetKit
#endif

struct TailnetRouteExclusions: Decodable {
    let incarnation: String
    let appliedRevision: String
    let effectiveDigest: String
    let controlRevision: String
    let expected: [String]
    let target: [String]
    let source: TailnetRouteSourceProof?
    let writer: TailnetWriterRequest?
}

struct TailnetWriterRequest: Decodable {
    let action: String
    let sequence: String
    let planner: String?
}

struct TailnetRouteSourceProof: Decodable {
    let instance: String
    let revision: String?
    let digests: [String: String]

    func bindToProvider(_ document: Data, appliedRevision: String) -> Self? {
        guard let hostInstance = Int64(instance), hostInstance > 0,
              revision == nil || revision == appliedRevision,
              let proof = Self.attest(document, digests: digests, instance: nil),
              proof.revision == revision else { return nil }
        return proof
    }

    static func attest(_ document: Data, digests: [String: String], instance: String?) -> Self? {
        guard let snapshot = try? JSONDecoder().decode(Snapshot.self, from: document),
              !digests.isEmpty, snapshot.ruleSets.count == digests.count,
              instance == nil || instance == snapshot.instanceStartedAtUnixNano,
              let first = snapshot.ruleSets.first else { return nil }
        let result = Self(instance: snapshot.instanceStartedAtUnixNano,
                          revision: first.watcherState == "managed-source" ? first.revision : nil,
                          digests: digests)
        return result.matches(snapshot) ? result : nil
    }

    func matches(_ document: Data) -> Bool {
        guard let snapshot = try? JSONDecoder().decode(Snapshot.self, from: document) else { return false }
        return matches(snapshot)
    }

    private func matches(_ snapshot: Snapshot) -> Bool {
        guard let instance = Int64(instance), instance > 0,
              !digests.isEmpty, digests.count <= 256,
              Int64(snapshot.instanceStartedAtUnixNano) == instance,
              snapshot.ruleSets.count == digests.count else { return false }
        var remaining = digests
        for rule in snapshot.ruleSets {
            guard rule.closed != true, let expected = remaining.removeValue(forKey: rule.tag),
                  !expected.isEmpty, expected == rule.activeDigest,
                  let sourceRevision = UInt64(rule.revision), sourceRevision > 0 else { return false }
            if let revision {
                guard UInt64(revision) == sourceRevision, rule.watcherState == "managed-source" else { return false }
            } else {
                guard rule.watcherState == "watching" else { return false }
            }
        }
        return true
    }

    private struct Snapshot: Decodable {
        let instanceStartedAtUnixNano: String
        let ruleSets: [Rule]
        enum CodingKeys: String, CodingKey {
            case instanceStartedAtUnixNano = "instance_started_at_unix_nano"
            case ruleSets = "rule_sets"
        }
    }

    private struct Rule: Decodable {
        let tag: String
        let activeDigest: String
        let revision: String
        let watcherState: String
        let closed: Bool?
        enum CodingKeys: String, CodingKey {
            case tag, revision, closed
            case activeDigest = "active_digest"
            case watcherState = "watcher_state"
        }
    }
}

enum TunnelRouteProof: String, Encodable { case applied, retained }

/// Compare the route prefix actually installed, independent of IPv6 spelling.
struct VpnRoutePrefix: Hashable {
    private let bytes: Data
    let length: Int
    var ipv4: Bool { bytes.count == 4 }
    var address: String {
        ipv4 ? IPv4Address(bytes)!.debugDescription : IPv6Address(bytes)!.debugDescription
    }
    var ipv4Mask: String { Self.mask(length, bytes: 4).map(String.init).joined(separator: ".") }

    private static func mask(_ length: Int, bytes: Int) -> [UInt8] {
        (0..<bytes).map { UInt8.max << (8 - min(8, max(0, length - $0 * 8))) }
    }

    init?(address: String, length: Int) {
        guard !address.contains("%"),
              let binary = IPv4Address(address)?.rawValue ?? IPv6Address(address)?.rawValue,
              (0...(binary.count * 8)).contains(length) else { return nil }
        self.length = length
        self.bytes = Data(zip(binary, Self.mask(length, bytes: binary.count)).map { $0 & $1 })
    }

    init?(_ cidr: String) {
        let parts = cidr.split(separator: "/", omittingEmptySubsequences: false)
        guard parts.count == 2, let length = Int(parts[1]), String(length) == parts[1] else { return nil }
        self.init(address: String(parts[0]), length: length)
    }

    init?(address: String, ipv4Mask: String) {
        guard let mask = IPv4Address(ipv4Mask)?.rawValue else { return nil }
        let length = mask.reduce(0) { $0 + $1.nonzeroBitCount }
        guard mask == Data(Self.mask(length, bytes: 4)) else { return nil }
        self.init(address: address, length: length)
        guard ipv4 else { return nil }
    }
}

/// Posted by the provider after it replaces its lifecycle report. It carries no
/// state; the App rereads its status snapshot.
func vpnStatusNotificationName() -> CFNotificationName? {
    (Bundle.main.object(forInfoDictionaryKey: "PolarisAppGroup") as? String)
        .map { CFNotificationName("\($0).vpn-status-changed" as CFString) }
}

func vpnPostStatusNotification() {
    guard let name = vpnStatusNotificationName() else { return }
    CFNotificationCenterPostNotification(CFNotificationCenterGetDarwinNotifyCenter(), name, nil, nil, true)
}

#if os(iOS)
/// Widgets and controls only reread the system VPN status when asked to.
func vpnReloadQuickControls() {
    WidgetCenter.shared.reloadAllTimelines()
    if #available(iOS 18.0, *) { ControlCenter.shared.reloadAllControls() }
}
#endif

func vpnAppGroupStorageDirectory(in container: URL, create: Bool) throws -> URL {
    // Use the system-assigned container's physical path. Foundation may return
    // the /var alias, which cannot be opened with an all-components no-link policy.
    guard let physicalPath = container.withUnsafeFileSystemRepresentation({ path in
        path.flatMap { Darwin.realpath($0, nil) }
    }) else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
    defer { free(physicalPath) }
    let flags = O_RDONLY | O_DIRECTORY | O_CLOEXEC
    let group = Darwin.open(physicalPath, flags | O_NOFOLLOW_ANY)
    guard group >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
    defer { Darwin.close(group) }
    if create && mkdirat(group, "polaris", 0o700) < 0 && errno != EEXIST {
        throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
    }
    let directory = Darwin.openat(group, "polaris", flags | O_NOFOLLOW)
    if directory < 0 {
        let reason = errno
        guard !create && reason == ENOENT else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(reason)) }
    } else {
        Darwin.close(directory)
    }
    return URL(fileURLWithFileSystemRepresentation: physicalPath, isDirectory: true, relativeTo: nil)
        .appendingPathComponent("polaris", isDirectory: true)
}

func vpnLibboxCommandBasePath(_ directory: URL) -> String {
    let path = directory.path
    // Darwin's sun_path has 104 bytes including NUL. Use the short /var
    // spelling for the command base only when it names the same directory.
    guard path.hasPrefix("/private/var/") else { return path }
    let alias = String(path.dropFirst("/private".count))
    var physical = stat(), logical = stat()
    guard stat(path, &physical) == 0, stat(alias, &logical) == 0,
          physical.st_dev == logical.st_dev, physical.st_ino == logical.st_ino
    else { return path }
    return alias
}

// Rust generations restart with the host process. A native nonce identifies the
// actual NE request independently of that process-local ordering counter.
func freshVpnRequestID(_ callerID: String) -> String { callerID + ":" + UUID().uuidString }

final class VpnPreferenceMutation {
    private(set) var requestID: String?
    var pending: Bool { requestID != nil }
    func begin(_ requestID: String) -> Bool {
        guard self.requestID == nil else { return false }
        self.requestID = requestID
        return true
    }
    @discardableResult
    func finish(_ requestID: String) -> Bool {
        guard self.requestID == requestID else { return false }
        self.requestID = nil
        return true
    }

    func reconcileRemoval(_ requestID: String, profileExists: Result<Bool, Error>,
                          persist: (Bool) throws -> Void) -> Result<Void, Error>? {
        guard finish(requestID) else { return nil }
        return Result {
            try persist((try? profileExists.get()) == false)
            guard try !profileExists.get() else {
                throw NSError(domain: "PolarisVPN", code: 1, userInfo: [
                    NSLocalizedDescriptionKey: "The Polaris VPN profile still appears in system preferences after removal."
                ])
            }
        }
    }
}

/// Main-queue admission seam used by the real load/save/reload/start callbacks.
/// Revocation may arrive before Tauri dispatches the corresponding Start.
final class VpnStartAdmission {
    private var revokedRequests = Set<String>()
    private var saturated = false
    func admit(_ requestID: String) -> VpnStartIntent? {
        guard !saturated, !requestID.isEmpty, !revokedRequests.contains(requestID) else { return nil }
        return VpnStartIntent(requestID)
    }
    func revoke(_ requestID: String, pending: VpnStartIntent?) {
        if let pending, pending.requestID == requestID { pending.revoke() }
        if revokedRequests.contains(requestID) { return }
        else if revokedRequests.count < 64 { revokedRequests.insert(requestID) }
        else { saturated = true } // Never evict an old revoked request and admit its late dispatch.
    }
}

func vpnObservationMessage(identity: [String: Any], nonce: String, expectedGeneration: UInt64? = nil) -> [String: Any] {
    var message = identity
    message["command"] = "observeSession"; message["observationNonce"] = nonce
    if let expectedGeneration { message["extensionGeneration"] = expectedGeneration }
    return message
}

let vpnForegroundRequired = "ForegroundRequired: Return to the foreground and explicitly retry the connection."

func vpnForegroundFailure(appActive: Bool, foregroundScene: Bool) -> String? {
    appActive && foregroundScene ? nil : vpnForegroundRequired
}

final class VpnStartIntent {
    let requestID: String
    private(set) var revoked = false
    private var terminal = false
    private(set) var submittedIdentity: [String: Any]?
    private(set) var submissionAttempted = false
    init(_ requestID: String) { self.requestID = requestID }
    var allowsContinuation: Bool { !revoked && !terminal }
    func submitted(_ identity: [String: Any]) { submissionAttempted = true; submittedIdentity = identity }
    func revoke() { revoked = true }
    func mayStop(_ profile: [String: Any]?) -> Bool {
        guard let submittedIdentity else { return false }
        return vpnIdentityMatches(submittedIdentity, profile)
    }
    @discardableResult func finish() -> Bool {
        guard !terminal else { return false }
        terminal = true
        return true
    }
    func noStoreTerminal() -> [String: Any]? {
        guard terminal, !submissionAttempted, submittedIdentity == nil else { return nil }
        return ["contractVersion": "polaris-ios-native-no-store-v1", "requestID": requestID,
                "startIntentFinished": true, "submissionAttempted": false, "storeConstruction": "NoStoreConstruction"]
    }
}

func vpnIdentityMatches(_ expected: [String: Any], _ actual: [String: Any]?) -> Bool {
    guard let actual else { return false }
    return ["sessionID", "requestID", "configDigest"].allSatisfy { key in
        guard let value = expected[key] as? String, !value.isEmpty else { return false }
        return actual[key] as? String == value
    }
}

private func vpnEvidenceBool(_ value: Any?) -> Bool? {
    guard let value = value as? NSNumber, CFGetTypeID(value) == CFBooleanGetTypeID() else { return nil }
    return value.boolValue
}

private func vpnEvidenceGeneration(_ value: Any?) -> UInt64? {
    guard let value = value as? NSNumber, CFGetTypeID(value) != CFBooleanGetTypeID() else { return nil }
    return UInt64(value.stringValue)
}

func vpnPreferencePending(_ preference: [String: Any]?) -> Bool? {
    vpnEvidenceBool(preference?["pending"])
}

/// The saved tuple is a profile anchor for new starts. Legacy profiles keep
/// their original runtime identity until a new run is durably bound to them.
func vpnRuntimeIdentity(profile: [String: Any]?, preference: [String: Any]?) -> [String: Any]? {
    guard let profile, vpnIdentityMatches(profile, profile),
          let preference, vpnPreferencePending(preference) == false else { return nil }
    if let prepared = preference["unsubmittedIdentity"] {
        guard let identity = prepared as? [String: Any], vpnIdentityMatches(identity, profile) else { return nil }
    }
    if preference["profileIdentity"] == nil && preference["runIdentity"] == nil {
        // A frozen anchor can outlive a lost attempt record. Only the exact
        // old-format preference intent proves this is still a legacy run.
        guard Set(preference.keys).isSubset(of: ["requestID", "pending", "unsubmittedIdentity"]),
              preference["requestID"] as? String == profile["requestID"] as? String else { return nil }
        return profile
    }
    guard let anchor = preference["profileIdentity"] as? [String: Any], vpnIdentityMatches(anchor, profile),
          let run = preference["runIdentity"] as? [String: Any], vpnIdentityMatches(run, run),
          preference["requestID"] as? String == run["requestID"] as? String,
          preference["unsubmittedIdentity"] == nil || vpnIdentityMatches(run, profile) else { return nil }
    return run
}

/// The configuration the provider last ran for the App, kept so that a start
/// without the App can repeat it. It holds node credentials: App Group only,
/// never logged.
struct VpnQuickStart: Codable {
    static let leafName = "quick-start.json"
    let sourceIdentity: String
    let configContent: String
    let configDigest: String
    let measurementCapture: String?

    init(sourceIdentity: String, configContent: String, measurementCapture: String?) {
        self.sourceIdentity = sourceIdentity
        self.configContent = configContent
        configDigest = Self.digest(Data(configContent.utf8))
        self.measurementCapture = measurementCapture
    }

    static func digest(_ content: Data) -> String {
        SHA256.hash(data: content).map { String(format: "%02x", $0) }.joined()
    }

    /// A lost write must not leave an older configuration to be repeated.
    func write(in directory: URL) {
        let url = directory.appendingPathComponent(Self.leafName)
        do { try vpnWriteForThisDevice(self, to: url) } catch { try? FileManager.default.removeItem(at: url) }
    }

    /// `quick_connect.rs` keeps the settings it last saw this file's configuration run with. Before the
    /// App runs another one they must go: if the App dies before it confirms the new run, going back to
    /// those settings would offer a configuration that connects somewhere else.
    static func forgetConfirmation(in directory: URL) {
        try? FileManager.default.removeItem(at: directory.appendingPathComponent("quick-connect-applied.json"))
    }
}

/// Node credentials and counters that only mean something on this device stay out of system backups.
private func vpnWriteForThisDevice(_ value: some Encodable, to url: URL) throws {
    var url = url
    try JSONEncoder().encode(value).write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    var values = URLResourceValues()
    values.isExcludedFromBackup = true
    try url.setResourceValues(values)
}

/// The widget's install-wide counters. A legacy file only knows the directions of traffic.
struct VpnTrafficTotal: Codable, Equatable {
    private static let leafName = "quick-traffic.json"
    var download: UInt64 = 0
    var upload: UInt64 = 0
    var cellular: UInt64 = 0
    var nonCellular: UInt64 = 0
    var connectionsSucceeded: UInt64 = 0
    var connectionsFailed: UInt64 = 0

    static func read(in directory: URL) -> Self? {
        (try? Data(contentsOf: directory.appendingPathComponent(leafName))).flatMap { try? JSONDecoder().decode(Self.self, from: $0) }
    }

    /// `run` holds one command server's counters across its instances, beginning at zero.
    /// Use the same pre-server total each time to write a checkpoint or final total.
    func adding(_ run: Self) -> Self {
        Self(download: download + run.download, upload: upload + run.upload, cellular: cellular + run.cellular,
             nonCellular: nonCellular + run.nonCellular,
             connectionsSucceeded: connectionsSucceeded + run.connectionsSucceeded,
             connectionsFailed: connectionsFailed + run.connectionsFailed)
    }

    func write(in directory: URL) {
        try? vpnWriteForThisDevice(self, to: directory.appendingPathComponent(Self.leafName))
    }
}

extension VpnTrafficTotal {
    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        download = try fields.decode(UInt64.self, forKey: .download)
        upload = try fields.decode(UInt64.self, forKey: .upload)
        cellular = try fields.decodeIfPresent(UInt64.self, forKey: .cellular) ?? 0
        nonCellular = try fields.decodeIfPresent(UInt64.self, forKey: .nonCellular) ?? 0
        connectionsSucceeded = try fields.decodeIfPresent(UInt64.self, forKey: .connectionsSucceeded) ?? 0
        connectionsFailed = try fields.decodeIfPresent(UInt64.self, forKey: .connectionsFailed) ?? 0
    }
}

/// The single rule for a start without the App. Widgets ask before offering it,
/// and the provider asks again under the admission lock. However the previous run
/// ended, it must no longer be able to write Tailscale state, and the App's saved
/// settings must still mean the connection it confirmed (`quick_connect.rs`).
/// Returns the retained configuration and the start intent of the new run.
func vpnQuickStart(in directory: URL, profile: [String: Any]?) throws -> (start: VpnQuickStart, intent: [String: Any]) {
    func read(_ name: String) throws -> Data {
        do { return try Data(contentsOf: directory.appendingPathComponent(name), options: .mappedIfSafe) }
        catch { throw refuse(name + " cannot be read") }
    }
    func refuse(_ reason: String) -> NSError {
        NSError(domain: "PolarisVPN", code: 2, userInfo: [NSLocalizedDescriptionKey: "Open Polaris to connect: " + reason])
    }
    let preference = try JSONSerialization.jsonObject(with: read("vpn-preference-intent.json")) as? [String: Any]
    guard let profile, vpnIdentityMatches(profile, profile) else { throw refuse("the VPN profile has no identity") }
    // The App settles its own pending write only against the record it left.
    guard vpnPreferencePending(preference) == false else { throw refuse("a VPN preference write is pending") }
    guard let report = try JSONSerialization.jsonObject(with: read("tunnel-lifecycle.json")) as? [String: Any],
          vpnProviderWitnessHasExited(report: report, directory: directory) || vpnStoppedProviderIsDrained(report)
    else { throw refuse("the previous tunnel process is still running") }
    let start = try JSONDecoder().decode(VpnQuickStart.self, from: read(VpnQuickStart.leafName))
    let applied = try JSONSerialization.jsonObject(with: read("quick-connect.json")) as? [String: Any]
    guard applied?["configDigest"] as? String == VpnQuickStart.digest(try read("config.json"))
    else { throw refuse("the settings changed since the last connection") }
    let next: [String: Any] = ["sessionID": UUID().uuidString, "requestID": freshVpnRequestID("quick"),
                               "configDigest": start.configDigest]
    return (start, vpnRunIntent(profile: profile, run: next))
}

/// Nothing in `vpnQuickStart` stands in the way of a second try, so a widget has to say itself
/// that the last start failed and the App can tell why.
func vpnLastStartFailed(in directory: URL) -> Bool {
    let report = (try? Data(contentsOf: directory.appendingPathComponent("tunnel-lifecycle.json")))
        .flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
    return report?["lifecycle"] as? String == "failed"
}

/// A provider process outlives its Stop for a moment. Its state can be reopened once
/// the core has closed and every Tailscale writer drained.
private func vpnStoppedProviderIsDrained(_ report: [String: Any]) -> Bool {
    guard let run = report["identity"] as? [String: Any], let digest = run["configDigest"] as? String,
          vpnTerminalReportConfirmsStop(identity: run, report: report, status: 1, stopRequestID: nil),
          let stores = vpnTailscaleStoreExport(report: report, configDigest: digest, terminal: true)?["instances"] as? [[String: Any]]
    else { return false }
    return stores.allSatisfy { ($0["nodes"] as? [Any])?.isEmpty == true } ||
        vpnTailscaleDirectoryExport(raw: report["tailscaleDirectoryScope"] as? String, configDigest: digest, terminal: true) != nil
}

let vpnLegacyFailedSaveProfileReusable = "LegacyFailedSaveProfileReusable"

/// The legacy save callback left this exact shape after a failed OS write.
func vpnIsLegacyFailedProfileSave(profile: [String: Any], preference: [String: Any]?) -> Bool {
    guard vpnIdentityMatches(profile, profile), let preference,
          Set(preference.keys) == ["requestID", "pending"], vpnPreferencePending(preference) == false,
          let failed = preference["requestID"] as? String, failed != profile["requestID"] as? String,
          failed.utf8.count == 32,
          failed.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else { return false }
    return true
}

/// A matched terminal report can authorize a successor without granting
/// authority over the previous run's files.
func vpnTerminalReportConfirmsStop(identity: [String: Any], report: [String: Any]?,
                                   status: Int, stopRequestID: String?) -> Bool {
    guard let report, let generation = vpnEvidenceGeneration(report["generation"]), generation > 1,
          let operation = report["operationRequestID"] as? String, !operation.isEmpty else { return false }
    var evidence = vpnSessionEvidence(profileIdentity: identity, report: report, stopRequestID: stopRequestID)
    evidence["status"] = status
    evidence["active"] = false
    evidence["running"] = false
    let source = vpnEvidenceGeneration(report["stopSourceGeneration"])
    guard report["stopSourceGeneration"] == nil || (source != nil && source != 0) else { return false }
    return vpnIdempotentStopIsConfirmed(evidence: evidence, expectedGeneration: source)
}

/// Called after a fresh preference load confirms that the Polaris profile is absent.
func vpnRemovedProfileRunEnd(preference: [String: Any]?, report: [String: Any]?,
                             directory: URL) -> [String: Any]? {
    guard let preference, preference["unsubmittedIdentity"] == nil,
          let report, let reported = report["identity"] as? [String: Any],
          let run = vpnRuntimeIdentity(profile: (preference["profileIdentity"] as? [String: Any]) ?? reported,
                                       preference: preference),
          vpnIdentityMatches(run, reported),
          let sessionID = run["sessionID"] as? String, let requestID = run["requestID"] as? String,
          let configDigest = run["configDigest"] as? String,
          vpnTerminalReportConfirmsStop(identity: run, report: report, status: 0, stopRequestID: nil)
            || vpnProviderWitnessHasExited(report: report, directory: directory) else { return nil }
    return ["sessionId": sessionID, "requestId": requestID,
            "configDigest": configDigest, "cleanupEvidence": "RemovedProfileRunEnded"]
}

func vpnRunIntent(profile: [String: Any], run: [String: Any], unsubmitted: Bool = false) -> [String: Any] {
    var intent: [String: Any] = ["pending": false, "profileIdentity": profile, "runIdentity": run]
    intent["requestID"] = run["requestID"]
    if unsubmitted { intent["unsubmittedIdentity"] = run }
    return intent
}

/// Without the original terminal callback, only a fresh absence read can settle removal.
func vpnReconciledRemovalIntent(_ preference: [String: Any]?, expectedRequestID: String? = nil,
                                profileAbsent: Bool) -> [String: Any]? {
    guard let preference, vpnPreferencePending(preference) == true,
          let requestID = preference["requestID"] as? String, requestID.hasPrefix("remove:"),
          UUID(uuidString: String(requestID.dropFirst("remove:".count))) != nil,
          expectedRequestID.map({ $0 == requestID }) ?? profileAbsent else { return nil }
    // The first removal implementation used the nonce prefix alone.
    if let operation = preference["operation"] {
        guard operation as? String == "remove" else { return nil }
    } else if preference.count != 2 {
        return nil
    }
    if let previous = preference["previousPreferenceIntent"] {
        guard let previous = previous as? [String: Any], vpnPreferencePending(previous) == false else { return nil }
        if !profileAbsent { return previous }
    }
    return ["requestID": requestID, "pending": false]
}

func vpnProfileWasNeverSubmitted(preference: [String: Any]?, identity: [String: Any], report: [String: Any]?) -> Bool {
    guard let preference, vpnPreferencePending(preference) == false,
          preference["requestID"] as? String == identity["requestID"] as? String,
          let unsubmitted = preference["unsubmittedIdentity"] as? [String: Any],
          vpnIdentityMatches(unsubmitted, identity) else { return false }
    guard let report else { return true }
    // A saved profile can follow an older report. Only a complete, unrelated
    // identity excludes a report for this save. Config digests may repeat.
    guard let reported = report["identity"] as? [String: Any],
          vpnIdentityMatches(reported, reported),
          let generation = vpnEvidenceGeneration(report["generation"]), generation > 0,
          let lifecycle = report["lifecycle"] as? String,
          ["starting", "running", "reloadAccepted", "stopping", "stopped", "failed", "uncertain"].contains(lifecycle),
          let operationRequestID = report["operationRequestID"] as? String, !operationRequestID.isEmpty else { return false }
    let requestID = identity["requestID"] as? String
    return reported["sessionID"] as? String != identity["sessionID"] as? String
        && reported["requestID"] as? String != requestID && operationRequestID != requestID
}

/// A live message is ordinary readiness only; cleanup evidence stays unknown.
func vpnLiveEvidence(profileIdentity: [String: Any]?, expectedIdentity: [String: Any],
                     observation: [String: Any], nonce: String,
                     expectedGeneration: UInt64? = nil, forColdAdoption: Bool = false) -> [String: Any]? {
    guard !nonce.isEmpty, vpnIdentityMatches(expectedIdentity, profileIdentity),
          observation["observationNonce"] as? String == nonce,
          let report = observation["report"] as? [String: Any],
          vpnIdentityMatches(expectedIdentity, report["identity"] as? [String: Any]),
          let generation = report["generation"] as? NSNumber, generation.uint64Value > 0,
          expectedGeneration == nil || expectedGeneration == generation.uint64Value,
          report["lifecycle"] as? String == "running",
          report["runtimeStopped"] as? Bool == false,
          !forColdAdoption || report["stopSourceGeneration"] == nil,
          report["cleanupError"] == nil, report["lastError"] == nil,
          report["uncertainSettingsGeneration"] == nil else { return nil }
    var result = vpnSessionEvidence(profileIdentity: profileIdentity, report: report)
    if let scope = vpnTailscaleStoreExport(report: report, configDigest: expectedIdentity["configDigest"] as? String, terminal: false) {
        result["tailscaleStoreScope"] = scope
    }
    if let cohort = report["managedColdStoreCohort"] {
        result["managedColdStoreCohort"] = cohort
    }
    if let reloadRuns = report["reloadStoreRuns"] {
        result["reloadStoreRuns"] = reloadRuns
    }
    return result
}

func vpnFailedActivationRuleSourceError(identity: [String: Any], observation: [String: Any],
                                        nonce: String, generation: UInt64) -> String? {
    guard !nonce.isEmpty, observation["observationNonce"] as? String == nonce,
          let report = observation["report"] as? [String: Any] else { return nil }
    return vpnFailedActivationRuleSourceError(identity: identity, report: report, generation: generation)
}

func vpnFailedActivationRuleSourceError(identity: [String: Any], report: [String: Any],
                                        generation: UInt64) -> String? {
    let prefix = "start or reload service: construct service instance: initial runtime source preparation failed: "
    guard vpnIdentityMatches(identity, report["identity"] as? [String: Any]),
          vpnEvidenceGeneration(report["generation"]) == generation,
          report["lifecycle"] as? String == "failed",
          report["operationRequestID"] as? String == identity["requestID"] as? String,
          let error = report["lastError"] as? String, error.hasPrefix(prefix)
    else { return nil }
    let detail = error.dropFirst(prefix.count)
    let pieces = detail.split(separator: " ", maxSplits: 1, omittingEmptySubsequences: false)
    let pathPrefix = "route.rule_set["
    guard pieces.count == 2,
          ["INVALID_SOURCE", "INVALID_SOURCE_VERSION", "SOURCE_READ_FAILED"].contains(String(pieces[0])),
          pieces[1].hasPrefix(pathPrefix), pieces[1].hasSuffix("]") else { return nil }
    let ordinal = pieces[1].dropFirst(pathPrefix.count).dropLast()
    guard let index = UInt64(ordinal), String(index) == ordinal else { return nil }
    return "\(prefix)\(pieces[0]) \(pathPrefix)\(index)]"
}

private func vpnHex64(_ value: String) -> Bool {
    value.utf8.count == 64 && value.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
}

/// Validate the complete original Go export, never a caller-made single-node proof.
func vpnTailscaleStoreExport(report: [String: Any], configDigest: String?, terminal: Bool) -> [String: Any]? {
    guard let configDigest, vpnHex64(configDigest), let raw = report["tailscaleStoreScope"] as? String,
          raw.utf8.count <= 256 * 1024,
          let value = try? JSONSerialization.jsonObject(with: Data(raw.utf8)) as? [String: Any],
          Set(value.keys) == Set(["contractVersion", "globalCleanupEvidence", "instances"]),
          value["contractVersion"] as? String == "polaris-ts-auth-writer-retirement-v1",
          value["globalCleanupEvidence"] as? String == "CleanupUnknown",
          let instances = value["instances"] as? [[String: Any]], !instances.isEmpty, instances.count <= 256,
          instances.contains(where: { $0["configDigest"] as? String == configDigest }) else { return nil }
    var nonces = Set<String>()
    for instance in instances {
        guard Set(instance.keys) == Set(["runNonce", "configDigest", "terminal", "censusComplete", "nodes"]),
              let nonce = instance["runNonce"] as? String, vpnHex64(nonce), nonces.insert(nonce).inserted,
              let runDigest = instance["configDigest"] as? String, vpnHex64(runDigest),
              let state = instance["terminal"] as? String, ["Unknown", "SealedDrained", "NoStoreConstruction"].contains(state),
              let complete = instance["censusComplete"] as? Bool,
              let nodes = instance["nodes"] as? [[String: Any]],
              !terminal || (complete && state != "Unknown") else { return nil }
        var tags = Set<String>(), directories = Set<String>()
        var sealed = false
        for node in nodes {
            guard Set(node.keys) == Set(["tag", "stateDirectory", "stateFile", "writerState", "stateFileState", "stateFileRevision", "profileState", "profileFingerprint"]),
                  let tag = node["tag"] as? String, !tag.isEmpty, tags.insert(tag).inserted,
                  let directory = node["stateDirectory"] as? String, directory.hasPrefix("/"), directory != "/",
                  !directory.contains("\0"), !directory.hasSuffix("/"), !directory.contains("//"),
                  !directory.split(separator: "/").contains(where: { $0 == "." || $0 == ".." }),
                  directories.insert(directory).inserted,
                  node["stateFile"] as? String == directory + "/tailscaled.state",
                  let writer = node["writerState"] as? String, ["Unknown", "SealedDrained", "NoStoreConstruction"].contains(writer),
                  let file = node["stateFileState"] as? String, ["Unknown", "Missing", "Regular"].contains(file),
                  let revision = node["stateFileRevision"] as? String,
                  (file == "Regular" ? vpnHex64(revision) : revision.isEmpty),
                  let profile = node["profileState"] as? String, ["Unknown", "None", "Bound"].contains(profile),
                  let fingerprint = node["profileFingerprint"] as? String,
                  (profile == "Bound" ? (vpnHex64(fingerprint) && file == "Regular") : fingerprint.isEmpty),
                  !terminal || writer != "Unknown" else { return nil }
            sealed = sealed || writer == "SealedDrained"
        }
        if terminal && state != (sealed ? "SealedDrained" : "NoStoreConstruction") { return nil }
    }
    return value
}

/// Only a fresh deferred prepareStop response can carry this field. File snapshots
/// continue to use vpnSessionEvidence and cannot manufacture scoped retirement.
func vpnRetirementEvidence(profileIdentity: [String: Any]?, expectedIdentity: [String: Any],
                           observation: [String: Any], nonce: String, stopRequestID: String,
                           expectedGeneration: UInt64? = nil) -> [String: Any]? {
    guard !nonce.isEmpty, !stopRequestID.isEmpty, vpnIdentityMatches(expectedIdentity, profileIdentity),
          observation["observationNonce"] as? String == nonce,
          let report = observation["report"] as? [String: Any],
          vpnIdentityMatches(expectedIdentity, report["identity"] as? [String: Any]),
          report["operationRequestID"] as? String == stopRequestID,
          report["lifecycle"] as? String == "stopped", report["runtimeStopped"] as? Bool == true,
          report["cleanupError"] == nil, report["lastError"] == nil, report["uncertainSettingsGeneration"] == nil,
          let source = report["stopSourceGeneration"] as? NSNumber, source.uint64Value > 0, source.uint64Value < UInt64.max,
          let stopped = report["generation"] as? NSNumber, stopped.uint64Value == source.uint64Value + 1,
          expectedGeneration == nil || expectedGeneration == source.uint64Value,
          let export = vpnTailscaleStoreExport(report: report, configDigest: expectedIdentity["configDigest"] as? String, terminal: true)
    else { return nil }
    var result = vpnSessionEvidence(profileIdentity: profileIdentity, report: report, stopRequestID: stopRequestID)
    result["tailscaleStoreRetirement"] = ["contractVersion": "polaris-ios-ts-store-retirement-v1",
        "sessionID": expectedIdentity["sessionID"]!, "startRequestID": expectedIdentity["requestID"]!,
        "configDigest": expectedIdentity["configDigest"]!, "sourceExtensionGeneration": source,
        "stopExtensionGeneration": stopped, "stopRequestID": stopRequestID, "observationNonce": nonce,
        "globalCleanupEvidence": "CleanupUnknown", "storeRetirement": export]
    return result
}

/// Only explicit system error receipts classify a denial. On device, rejecting or
/// cancelling the permission sheet both return only NEVPNErrorDomain 5 to save.
/// Other NE codes, other stages and any timeout remain StartupFailed/ReadyUnknown.
func vpnStartFailure(_ error: Error, stage: String) -> String {
    let system = error as NSError
    let underlying = system.userInfo[NSUnderlyingErrorKey] as? NSError
    let errors = [system] + (underlying.map { [$0] } ?? [])
    if stage == "save", errors.contains(where: {
        ($0.domain == NSCocoaErrorDomain && $0.code == NSUserCancelledError)
            || ($0.domain == "NEVPNErrorDomain" && $0.code == 5)
            || ($0.domain == NSPOSIXErrorDomain && ($0.code == 1 || $0.code == 13))
    }) { return "PermissionDenied: System VPN configuration permission was rejected. " + system.localizedDescription }
    return "StartupFailed: VPN \(stage) failed. " + system.localizedDescription
}

func vpnIdleFailure(evidence: [String: Any], profileExists: Bool, active: Bool) -> String? {
    guard !active else { return nil }
    return vpnStopFailure(evidence: evidence, profileExists: profileExists)
}

let vpnProfileReusableAfterProviderExit = "ProfileReusableAfterProviderProcessExit"
let vpnProfileReusableAfterFailedStop = "ProfileReusableAfterFailedStopProviderExit"

/// A recovery intent can precede a failed first report. Its predecessor
/// supplies Start proof only. It does not change the current runtime identity.
func vpnRecoveryReportMatches(run: [String: Any], preference: [String: Any]?,
                              predecessor: [String: Any], reportDigest: String) -> Bool {
    vpnIdentityMatches(run, predecessor) ||
        vpnUnpublishedRecoveryMatches(run: run, preference: preference, predecessor: predecessor, reportDigest: reportDigest)
}

func vpnUnpublishedRecoveryMatches(run: [String: Any], preference: [String: Any]?,
                                   predecessor: [String: Any], reportDigest: String) -> Bool {
    guard let preference, vpnPreferencePending(preference) == false,
          Set(preference.keys).isSubset(of: ["requestID", "pending", "profileIdentity", "runIdentity",
                                           "predecessorReportDigest", "recoveryStartFenced", "legacyRecovery", "legacyPreviousClaim"]),
          preference["profileIdentity"] != nil,
          preference["recoveryStartFenced"] == nil || vpnEvidenceBool(preference["recoveryStartFenced"]) == true,
          preference["legacyRecovery"] == nil || vpnEvidenceBool(preference["legacyRecovery"]) == true,
          preference["legacyPreviousClaim"] == nil || (vpnEvidenceBool(preference["legacyRecovery"]) == true &&
              (preference["legacyPreviousClaim"] as? [String: Any]).flatMap(VpnLegacyRecoveryBinding.Identity.init) != nil),
          vpnIdentityMatches(run, preference["runIdentity"] as? [String: Any]),
          preference["requestID"] as? String == run["requestID"] as? String,
          preference["predecessorReportDigest"] as? String == reportDigest,
          vpnIdentityMatches(predecessor, predecessor),
          predecessor["requestID"] as? String != run["requestID"] as? String,
          predecessor["sessionID"] as? String != run["sessionID"] as? String else { return false }
    return true
}

struct VpnLegacyRecoveryBinding: Codable, Equatable {
    let reportDigest: String
    let profile: Identity
    let run: Identity

    struct Identity: Codable, Equatable {
        let sessionID: String
        let requestID: String
        let configDigest: String

        var fields: [String: Any] { ["sessionID": sessionID, "requestID": requestID, "configDigest": configDigest] }

        init?(_ value: [String: Any]) {
            guard let sessionID = value["sessionID"] as? String, !sessionID.isEmpty,
                  let requestID = value["requestID"] as? String, !requestID.isEmpty,
                  let configDigest = value["configDigest"] as? String, vpnHex64(configDigest) else { return nil }
            self.sessionID = sessionID
            self.requestID = requestID
            self.configDigest = configDigest
        }
    }

    init?(profile: [String: Any], predecessor: [String: Any], report: [String: Any], digest: String) {
        guard vpnHex64(digest), let profile = Identity(profile), let predecessorIdentity = Identity(predecessor),
              report["providerWitness"] == nil, report["cleanupEvidence"] as? String == "CleanupUnknown",
              report["cleanupStages"] == nil, report["stopOriginalDirectoryScope"] == nil,
              vpnMayReuseProfileAfterProviderExit(identity: predecessor, report: report),
              vpnManagedRecoveryCohortMatches(report: report, digest: predecessorIdentity.configDigest,
                                              requireLegacyShape: true) else { return nil }
        self.reportDigest = digest
        self.profile = profile
        self.run = predecessorIdentity
    }
}

struct VpnLegacyRecoveryProof: Codable {
    let binding: VpnLegacyRecoveryBinding
    let armedTick: UInt64
    var claim: Claim? = nil

    struct Report: Codable, Equatable {
        let run: VpnLegacyRecoveryBinding.Identity
        let digest: String
    }

    struct Claim: Codable, Equatable {
        let firstReport: Report
        let predecessorReport: Report
    }

    func permits(_ expected: VpnLegacyRecoveryBinding, tick: UInt64) -> Bool {
        // The public continuous clock never moves backward within its current
        // system time domain, including across sleep. Equality proves nothing.
        // An exact retained provider claim has already passed the comparison.
        binding == expected && (claim != nil || (tick != 0 && tick < armedTick))
    }

    func matches(_ report: Report, original: VpnLegacyRecoveryBinding?) -> Bool {
        if let original, original == binding { return true }
        return report == claim?.firstReport || report == claim?.predecessorReport
    }

    func matchesIntent(current: VpnLegacyRecoveryBinding.Identity?,
                       previousClaim: VpnLegacyRecoveryBinding.Identity?) -> Bool {
        guard let claimed = claim?.firstReport.run else { return previousClaim == nil }
        return claimed == current || claimed == previousClaim
    }
}

func vpnRecoveryStopsClear(in directory: URL, for identities: [[String: Any]]) throws -> Bool {
    guard let intent = try vpnReadStopIntent(in: directory) else { return true }
    guard let stop = VpnLegacyRecoveryBinding.Identity(intent),
          let request = intent["stopRequestID"] as? String, !request.isEmpty else { return false }
    return identities.allSatisfy { fields in
        guard let run = VpnLegacyRecoveryBinding.Identity(fields) else { return false }
        return run.sessionID != stop.sessionID && run.requestID != stop.requestID
    }
}

private func vpnReadStopIntent(in directory: URL) throws -> [String: Any]? {
    let url = directory.appendingPathComponent("vpn-stop-intent.json")
    let data: Data
    do { data = try Data(contentsOf: url) }
    catch let error as CocoaError where error.code == .fileReadNoSuchFile { return nil }
    guard let intent = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
        // An existing malformed intent must never be interpreted as absent.
        return [:]
    }
    return intent
}

#if os(iOS)
/// The sole app-owned item used by the explicit legacy recovery operation.
/// No synchronizing store, user auth policy, or wider query is involved.
enum VpnLegacyRecoveryStore {
    static func tick() -> UInt64 {
        var value = timespec()
        guard clock_gettime(CLOCK_MONOTONIC_RAW, &value) == 0,
              value.tv_sec >= 0, (0..<1_000_000_000).contains(value.tv_nsec) else { return 0 }
        let (seconds, overflow) = UInt64(value.tv_sec).multipliedReportingOverflow(by: 1_000_000_000)
        let (tick, additionOverflow) = seconds.addingReportingOverflow(UInt64(value.tv_nsec))
        return overflow || additionOverflow ? 0 : tick
    }

    private static func query() throws -> [String: Any] {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "PolarisAppGroup") as? String,
              group.hasPrefix("group.") else { throw failure }
        return [kSecClass as String: kSecClassGenericPassword, kSecAttrAccessGroup as String: group,
                kSecAttrService as String: "Polaris iOS VPN legacy recovery", kSecAttrAccount as String: "predecessor-v1",
                kSecAttrSynchronizable as String: false]
    }

    private static func noninteractiveQuery() throws -> [String: Any] {
        var attributes = try query()
        let context = LAContext()
        context.interactionNotAllowed = true
        attributes[kSecUseAuthenticationContext as String] = context
        return attributes
    }

    static func read() throws -> VpnLegacyRecoveryProof? {
        var attributes = try noninteractiveQuery()
        attributes[kSecReturnAttributes as String] = true
        attributes[kSecReturnData as String] = true
        attributes[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(attributes as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let values = result as? [String: Any],
              values[kSecAttrAccessible as String] as? String == kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly as String,
              let bytes = values[kSecValueData as String] as? Data,
              let proof = try? JSONDecoder().decode(VpnLegacyRecoveryProof.self, from: bytes) else { throw failure }
        return proof
    }

    static func arm(_ binding: VpnLegacyRecoveryBinding, replacing: Bool) throws {
        let tick = tick()
        guard tick != 0 else { throw failure }
        let proof = VpnLegacyRecoveryProof(binding: binding, armedTick: tick)
        if replacing { try write(proof); return }
        var attributes = try query()
        attributes[kSecAttrAccessible as String] = kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly
        attributes[kSecValueData as String] = try JSONEncoder().encode(proof)
        guard SecItemAdd(attributes as CFDictionary, nil) == errSecSuccess else { throw failure }
    }

    static func reserve(_ proof: VpnLegacyRecoveryProof, for claim: VpnLegacyRecoveryProof.Claim) throws {
        var next = proof
        next.claim = claim
        try write(next)
    }

    private static func write(_ proof: VpnLegacyRecoveryProof) throws {
        let values = [kSecValueData as String: try JSONEncoder().encode(proof)]
        guard SecItemUpdate(try noninteractiveQuery() as CFDictionary, values as CFDictionary) == errSecSuccess else { throw failure }
    }

    static func consume() throws {
        guard SecItemDelete(try noninteractiveQuery() as CFDictionary) == errSecSuccess else { throw failure }
    }

    private static let failure = NSError(domain: "PolarisVPN", code: 1, userInfo: [
        NSLocalizedDescriptionKey: "The device-only VPN recovery record could not be verified."
    ])
}
#endif

private func vpnManagedRecoveryCohortMatches(report: [String: Any], digest: String,
                                              requireLegacyShape: Bool = false) -> Bool {
    guard let raw = report["managedColdStoreCohort"] as? String, raw.utf8.count <= 256 * 1024,
          let cohort = (try? JSONSerialization.jsonObject(with: Data(raw.utf8))) as? [String: Any],
          cohort["contractVersion"] as? String == "polaris-ts-startup-cohort-v1",
          vpnEvidenceBool(cohort["censusComplete"]) == true,
          (cohort["initialChildren"] as? [[String: Any]])?.isEmpty == true,
          let parent = cohort["parent"] as? [String: Any], (parent["nodes"] as? [[String: Any]])?.isEmpty == true,
          parent["configDigest"] as? String == digest,
          let auth = vpnTailscaleStoreExport(report: report, configDigest: digest, terminal: false),
          let run = (auth["instances"] as? [[String: Any]])?.first,
          parent["runNonce"] as? String == run["runNonce"] as? String else { return false }
    return !requireLegacyShape || (Set(cohort.keys) == ["contractVersion", "censusComplete", "parent", "initialChildren"] &&
        Set(parent.keys) == Set(run.keys) && vpnEvidenceBool(parent["censusComplete"]) != nil &&
        parent["terminal"] as? String == "Unknown" && run["terminal"] as? String == "Unknown")
}

/// The exact provider-owned FIFO must already exist. A writer open never writes bytes.
func vpnWitnessedProviderExit(identity: [String: Any], report: [String: Any], directory: URL) -> Bool {
    guard report["cleanupEvidence"] as? String == "CleanupUnknown",
          report["cleanupStages"] == nil, report["stopOriginalDirectoryScope"] == nil,
          vpnMayReuseProfileAfterProviderExit(identity: identity, report: report)
              || vpnFailedStartHasEmptyInventory(identity: identity, report: report) else { return false }
    if report["managedColdStoreCohort"] != nil {
        guard let digest = identity["configDigest"] as? String,
              vpnManagedRecoveryCohortMatches(report: report, digest: digest) else { return false }
    }
    return vpnProviderWitnessHasExited(report: report, directory: directory)
}

private func vpnProviderWitnessHasExited(report: [String: Any], directory: URL) -> Bool {
    // The device number belongs to one mount and can change when the phone restarts.
    guard let witness = report["providerWitness"] as? [String: Any],
          let inode = vpnEvidenceGeneration(witness["inode"]), inode != 0 else { return false }
    let path = directory.appendingPathComponent("provider-liveness.fifo").path
    func matches() -> Bool {
        var info = stat()
        return lstat(path, &info) == 0 && info.st_mode & S_IFMT == S_IFIFO && info.st_nlink == 1 && info.st_ino == inode
    }
    guard matches() else { return false }
    let descriptor = open(path, O_WRONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC)
    if descriptor >= 0 { Darwin.close(descriptor); return false }
    return errno == ENXIO && matches()
}

/// Evidence for starting a new process only. The old Stop still failed.
struct VpnFailedStopRecovery {
    let predecessor: VpnLegacyRecoveryBinding.Identity
    let requestID: String
    let sourceGeneration: UInt64
    let reportDigest: String
    let emptyRuns: [String: String]

    init?(report: [String: Any], reportDigest: String, directory: URL,
          withheld: ((String) -> Void)? = nil) {
        guard vpnHex64(reportDigest), let identity = report["identity"] as? [String: Any],
              let predecessor = VpnLegacyRecoveryBinding.Identity(identity),
              let request = report["operationRequestID"] as? String, !request.isEmpty, request != predecessor.requestID,
              let source = vpnEvidenceGeneration(report["stopSourceGeneration"]), source > 0, source < UInt64.max,
              vpnEvidenceGeneration(report["generation"]) == source + 1,
              report["cleanupEvidence"] as? String == "CleanupUnknown",
              report["lifecycle"] as? String == "uncertain",
              vpnEvidenceBool(report["runtimeStopped"]) == true,
              let error = report["cleanupError"] as? String, !error.isEmpty,
              let stages = report["cleanupStages"] as? [String: Any],
              let close = stages["coreClose"] as? String, ["returned", "failed"].contains(close),
              let reset = stages["nativeReset"] as? [String: Any],
              let tunUncertain = vpnEvidenceBool(reset["tunCustodyUncertain"]), close == "failed" || tunUncertain
        else { withheld?("terminal-report"); return nil }
        guard report["uncertainSettingsGeneration"] == nil, vpnEvidenceBool(reset["settingsCallbackPending"]) == false
        else { withheld?("settings-unconfirmed"); return nil }
        guard report["lastError"] == nil else { withheld?("terminal-report"); return nil }
        guard let intent = try? vpnReadStopIntent(in: directory), vpnIdentityMatches(identity, intent),
              intent["stopRequestID"] as? String == request
        else { withheld?("stop-intent"); return nil }
        guard vpnProviderWitnessHasExited(report: report, directory: directory)
        else { withheld?("provider-exit"); return nil }
        guard let emptyRuns = vpnFailedStopStoreBoundary(report: report, configDigest: predecessor.configDigest)
        else { withheld?("store-census"); return nil }
        self.predecessor = predecessor
        self.requestID = request
        self.sourceGeneration = source
        self.reportDigest = reportDigest
        self.emptyRuns = emptyRuns
    }

    func permitsActivation(in directory: URL, preference: [String: Any]?, run: [String: Any]) throws -> Bool {
        // The successor now owns the FIFO and has replaced the report with its
        // own admission. Recheck the durable old Stop and digest-bound intent.
        guard vpnUnpublishedRecoveryMatches(run: run, preference: preference,
                                            predecessor: predecessor.fields, reportDigest: reportDigest),
              preference?["recoveryStartFenced"] == nil, preference?["legacyRecovery"] == nil,
              let intent = try vpnReadStopIntent(in: directory) else { return false }
        return vpnIdentityMatches(predecessor.fields, intent) && intent["stopRequestID"] as? String == requestID
    }

    func matches(_ stop: VpnUnconfirmedStop) -> Bool {
        vpnIdentityMatches(predecessor.fields, stop.identity) &&
            requestID == stop.requestID && (stop.sourceGeneration == nil || sourceGeneration == stop.sourceGeneration)
    }

    func startEvidence(_ evidence: [String: Any]) -> [String: Any] {
        var result = evidence
        result["cleanupEvidence"] = vpnProfileReusableAfterFailedStop
        result["providerRecoveryDigest"] = reportDigest
        result.removeValue(forKey: "lastError")
        result["failedStopEmptyRuns"] = vpnEvidenceBool(evidence["stopCleanupFailed"]) == true && !emptyRuns.isEmpty
            ? emptyRuns : nil
        return result
    }
}

/// The original server's retained inventory can be empty after a failed
/// first-generation managed Start. Combined with proven provider exit, this
/// allows only a successor Start on the same profile.
func vpnFailedStartHasEmptyInventory(identity: [String: Any], report: [String: Any]) -> Bool {
    guard vpnIdentityMatches(identity, report["identity"] as? [String: Any]),
          let digest = identity["configDigest"] as? String, vpnHex64(digest),
          report["lifecycle"] as? String == "failed", vpnEvidenceBool(report["runtimeStopped"]) == true,
          vpnEvidenceGeneration(report["generation"]) == 1,
          report["operationRequestID"] as? String == identity["requestID"] as? String,
          let error = report["lastError"] as? String, !error.isEmpty,
          report["cleanupEvidence"] as? String == "CleanupUnknown",
          report["cleanupError"] == nil, report["cleanupStages"] == nil,
          report["stopSourceGeneration"] == nil, report["stopOriginalDirectoryScope"] == nil,
          report["uncertainSettingsGeneration"] == nil, report["managedColdStoreCohort"] == nil,
          report["tailscaleDirectoryScope"] == nil,
          let raw = report["tailscaleStoreScope"] as? String, raw.utf8.count <= 256 * 1024,
          let inventory = (try? JSONSerialization.jsonObject(with: Data(raw.utf8))) as? [String: Any],
          Set(inventory.keys) == ["contractVersion", "globalCleanupEvidence", "instances"],
          inventory["contractVersion"] as? String == "polaris-ts-auth-writer-retirement-v1",
          inventory["globalCleanupEvidence"] as? String == "CleanupUnknown",
          (inventory["instances"] as? [Any])?.isEmpty == true else { return false }
    return true
}

/// The OS reported provider death. Only an exact original run with an empty
/// directory and auth inventory may reuse its profile without a Go stop receipt.
/// This grants no retirement or journal-deletion authority.
func vpnMayReuseProfileAfterProviderExit(identity: [String: Any], report: [String: Any]) -> Bool {
    guard vpnIdentityMatches(identity, report["identity"] as? [String: Any]),
          let digest = identity["configDigest"] as? String,
          report["lifecycle"] as? String == "running",
          vpnEvidenceBool(report["runtimeStopped"]) == false,
          vpnEvidenceGeneration(report["generation"]) == 1,
          report["operationRequestID"] as? String == identity["requestID"] as? String,
          report["stopSourceGeneration"] == nil,
          report["uncertainSettingsGeneration"] == nil,
          report["cleanupError"] == nil, report["lastError"] == nil,
          let auth = vpnTailscaleStoreExport(report: report, configDigest: digest, terminal: false),
          let directory = vpnTailscaleDirectoryExport(raw: report["tailscaleDirectoryScope"] as? String,
                                                      configDigest: digest, terminal: false),
          let authRuns = auth["instances"] as? [[String: Any]], authRuns.count == 1,
          let directoryRuns = directory["instances"] as? [[String: Any]], directoryRuns.count == 1,
          let authRun = authRuns.first, let directoryRun = directoryRuns.first,
          authRun["runNonce"] as? String == directoryRun["runNonce"] as? String,
          (authRun["nodes"] as? [[String: Any]])?.isEmpty == true,
          (directoryRun["nodes"] as? [[String: Any]])?.isEmpty == true else { return false }
    return true
}

func vpnStopFailure(evidence: [String: Any], profileExists: Bool) -> String? {
    guard profileExists else { return nil }
    if let reportedError = evidence["cleanupError"] ?? evidence["lastError"] {
        guard let error = reportedError as? String else { return "The VPN lifecycle report is unreadable; cleanup is unknown" }
        return "System VPN is disconnected; extension reported: " + error
    }
    if evidence["uncertainSettingsGeneration"] != nil {
        return "System VPN is disconnected, but the original NE settings operation remains uncertain. Inspect Settings before retrying."
    }
    guard evidence["ownership"] as? String == "ownedSessionReported",
          vpnEvidenceBool(evidence["runtimeStopped"]) == true,
          evidence["lifecycle"] as? String == "stopped" else {
        return "System VPN is disconnected, but this stop request has no matching completed extension report; cleanup is unknown. Inspect Settings before retrying."
    }
    return nil
}

/// Report identity is independent from bundle/profile matching. The latter only
/// permits addressing that manager; it cannot prove Go resource ownership.
func vpnSessionEvidence(profileIdentity: [String: Any]?, report: [String: Any]?, stopRequestID: String? = nil) -> [String: Any] {
    var result: [String: Any] = ["ownership": "profileMatchedUnattested", "cleanupEvidence": "CleanupUnknown"]
    guard let expected = profileIdentity,
          let sessionID = expected["sessionID"] as? String,
          let requestID = expected["requestID"] as? String,
          let configDigest = expected["configDigest"] as? String else { return result }
    result["sessionId"] = sessionID; result["requestId"] = requestID; result["configDigest"] = configDigest
    guard let report, let identity = report["identity"] as? [String: Any],
          identity["sessionID"] as? String == sessionID,
          identity["requestID"] as? String == requestID,
          identity["configDigest"] as? String == configDigest else { return result }
    guard report["cleanupError"] == nil || report["cleanupError"] is String,
          report["lastError"] == nil || report["lastError"] is String,
          report["runtimeStopped"] == nil || vpnEvidenceBool(report["runtimeStopped"]) != nil,
          report["generation"] == nil || vpnEvidenceGeneration(report["generation"]) != nil else {
        result["lastError"] = "The VPN lifecycle report is unreadable; cleanup is unknown"
        return result
    }
    result["ownership"] = "ownedSessionReported"
    result["lifecycle"] = report["lifecycle"]
    result["cleanupError"] = report["cleanupError"]
    result["lastError"] = report["lastError"]
    result["extensionGeneration"] = report["generation"]
    result["uncertainSettingsGeneration"] = report["uncertainSettingsGeneration"]
    // A prior stopped file may describe the same session but not this stop request.
    let operation = report["operationRequestID"] as? String
    guard stopRequestID == nil || operation == stopRequestID else { return result }
    result["runtimeStopped"] = report["runtimeStopped"]
    // A failed terminal is useful for display but grants no cleanup authority.
    if let stopRequestID, !stopRequestID.isEmpty,
       vpnEvidenceBool(report["runtimeStopped"]) == true,
       let phase = report["lifecycle"] as? String, phase == "stopped" || phase == "uncertain",
       let generation = vpnEvidenceGeneration(report["generation"]), generation > 1,
       vpnEvidenceGeneration(report["stopSourceGeneration"]) == generation - 1,
       let error = report["cleanupError"] as? String, !error.isEmpty,
       let stages = report["cleanupStages"] as? [String: Any],
       let reset = stages["nativeReset"] as? [String: Any],
       stages["coreClose"] as? String == "failed" || vpnEvidenceBool(reset["settingsCallbackPending"]) == true ||
           vpnEvidenceBool(reset["tunCustodyUncertain"]) == true {
        result["stopCleanupFailed"] = true
    }
    // An exact ordinary Stop may compare the terminal empty census with its
    // original live runs. Only the fresh prepareStop reply carries retirement.
    guard let operation, !operation.isEmpty,
          report["lifecycle"] as? String == "stopped", vpnEvidenceBool(report["runtimeStopped"]) == true,
          report["cleanupError"] == nil, report["lastError"] == nil, report["uncertainSettingsGeneration"] == nil,
          let generation = vpnEvidenceGeneration(report["generation"]), generation > 1 else { return result }
    let source = report["stopSourceGeneration"]
    guard (source == nil && stopRequestID == nil) || vpnEvidenceGeneration(source) == generation - 1,
          let scope = vpnTailscaleStoreExport(report: report, configDigest: configDigest, terminal: true),
          let runs = scope["instances"] as? [[String: Any]],
          runs.allSatisfy({ ($0["nodes"] as? [[String: Any]])?.isEmpty == true }) else { return result }
    result["tailscaleStoreScope"] = scope
    return result
}

/// A repeat host Stop may observe the existing terminal report, but cannot
/// mint a new prepareStop/retirement receipt or change its durable request ID.
func vpnIdempotentStopIsConfirmed(evidence: [String: Any], expectedGeneration: UInt64?) -> Bool {
    guard evidence["active"] as? Bool == false,
          evidence["running"] as? Bool == false,
          let status = evidence["status"] as? Int, status == 0 || status == 1,
          evidence["ownership"] as? String == "ownedSessionReported",
          evidence["lifecycle"] as? String == "stopped",
          evidence["runtimeStopped"] as? Bool == true,
          evidence["cleanupError"] == nil, evidence["lastError"] == nil,
          evidence["uncertainSettingsGeneration"] == nil else { return false }
    if let expectedGeneration {
        guard expectedGeneration < UInt64.max,
              let stopped = evidence["extensionGeneration"] as? NSNumber,
              stopped.uint64Value == expectedGeneration + 1 else { return false }
    }
    return true
}

struct VpnUnconfirmedStop {
    let identity: [String: Any]
    let requestID: String
    let sourceGeneration: UInt64?

    func canBeReplaced(by submittedStop: Self?) -> Bool {
        guard let submittedStop else { return false }
        return vpnIdentityMatches(identity, submittedStop.identity)
    }

    /// A durable terminal report can settle the host observation, but grants no writer retirement receipt.
    func isSettled(evidence: [String: Any], managerIdentity: [String: Any],
                   stopIntent: String?, report: [String: Any]?) -> Bool {
        guard let report, !requestID.isEmpty, let sourceGeneration, sourceGeneration > 0,
              vpnIdentityMatches(identity, managerIdentity),
              vpnIdentityMatches(identity, report["identity"] as? [String: Any]),
              stopIntent == requestID, report["operationRequestID"] as? String == requestID,
              vpnEvidenceGeneration(report["stopSourceGeneration"]) == sourceGeneration else { return false }
        return vpnIdempotentStopIsConfirmed(evidence: evidence, expectedGeneration: sourceGeneration)
    }
}

/// Called only with a raw session snapshot (host-only uncertainty excluded).
/// Provider/preference errors remain in that snapshot and cannot be cleared.
func vpnRecoverRepeatedStop(evidence: [String: Any], expectedGeneration: UInt64?,
                            uncertainSession: inout String?, uncertainReason: inout String?) -> Bool {
    guard vpnIdempotentStopIsConfirmed(evidence: evidence, expectedGeneration: expectedGeneration) else { return false }
    if let uncertainSession, uncertainSession != evidence["sessionId"] as? String { return false }
    uncertainSession = nil
    uncertainReason = nil
    return true
}

/// The actual host Stop catch records its own failure without rebinding an
/// already uncertain different session (or a broader unscoped uncertainty).
func vpnRecordStopFailure(sessionID: String?, reason: String,
                          uncertainSession: inout String?, uncertainReason: inout String?) {
    if uncertainSession != nil || uncertainReason != nil {
        guard uncertainSession == sessionID else { return }
    }
    uncertainSession = sessionID
    uncertainReason = reason
}

/// Independent directory ABI. Authentication exports are deliberately rejected.
func vpnTailscaleDirectoryExport(raw: String?, configDigest: String, terminal: Bool,
                                 requireComplete: Bool = true) -> [String: Any]? {
    guard vpnHex64(configDigest), let raw, raw.utf8.count <= 256 * 1024,
          let value = try? JSONSerialization.jsonObject(with: Data(raw.utf8)) as? [String: Any],
          Set(value.keys) == Set(["contractVersion", "globalCleanupEvidence", "instances"]),
          value["contractVersion"] as? String == "polaris-ts-directory-retirement-v1",
          value["globalCleanupEvidence"] as? String == "CleanupUnknown",
          let instances = value["instances"] as? [[String: Any]], !instances.isEmpty, instances.count <= 256,
          instances.contains(where: { $0["configDigest"] as? String == configDigest }) else { return nil }
    var nonces = Set<String>()
    for instance in instances {
        guard Set(instance.keys) == Set(["runNonce", "configDigest", "terminal", "censusComplete", "nodes"]),
              let nonce = instance["runNonce"] as? String, vpnHex64(nonce), nonces.insert(nonce).inserted,
              let runDigest = instance["configDigest"] as? String, vpnHex64(runDigest),
              let complete = vpnEvidenceBool(instance["censusComplete"]), complete || (!terminal && !requireComplete),
              let state = instance["terminal"] as? String,
              ["Unknown", "SealedDrained", "NoDirectoryConstruction"].contains(state),
              let nodes = instance["nodes"] as? [[String: Any]], nodes.count <= 256,
              !terminal || state == (nodes.isEmpty ? "NoDirectoryConstruction" : "SealedDrained") else { return nil }
        var tags = Set<String>(), directories = Set<String>()
        for node in nodes {
            guard Set(node.keys) == Set(["tag", "stateDirectory", "directoryIdentity", "incarnation", "directoryEpoch", "writerState", "censusVersion", "failure"]),
                  let tag = node["tag"] as? String, !tag.isEmpty, tags.insert(tag).inserted,
                  let directory = node["stateDirectory"] as? String, directory.hasPrefix("/"), directory != "/",
                  !directory.contains("\0"), !directory.hasSuffix("/"), !directory.contains("//"),
                  !directory.split(separator: "/").contains(where: { $0 == "." || $0 == ".." }),
                  directories.insert(directory).inserted,
                  let identity = node["directoryIdentity"] as? String,
                  let incarnation = node["incarnation"] as? String, incarnation.utf8.count == 32,
                  incarnation.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }),
                  let epoch = node["directoryEpoch"] as? String, epoch.utf8.count == 32,
                  epoch.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }),
                  node["censusVersion"] as? Int == 1,
                  let writer = node["writerState"] as? String, ["Unknown", "SealedDrained"].contains(writer),
                  let failure = node["failure"] as? String,
                  !terminal || (writer == "SealedDrained" && failure.isEmpty) else { return nil }
            let parts = identity.split(separator: ":", omittingEmptySubsequences: false)
            guard parts.count == 5, parts[0] == "unix",
                  parts.dropFirst().allSatisfy({ part in
                      guard let number = UInt64(part) else { return false }
                      return String(number) == part
                  }) else { return nil }
        }
    }
    return value
}

private func vpnDirectoryCensus(_ export: [String: Any]) -> Set<Data>? {
    guard let instances = export["instances"] as? [[String: Any]] else { return nil }
    var result = Set<Data>()
    for instance in instances {
        guard let nodes = instance["nodes"] as? [[String: Any]] else { return nil }
        let scopes = nodes.map { node in
            ["tag": node["tag"]!, "stateDirectory": node["stateDirectory"]!,
             "directoryIdentity": node["directoryIdentity"]!, "incarnation": node["incarnation"]!, "directoryEpoch": node["directoryEpoch"]!]
        }
        // Sort canonical node encodings so harmless export ordering is irrelevant.
        guard let encodedScopes = try? scopes.map({ try JSONSerialization.data(withJSONObject: $0, options: .sortedKeys) }) else { return nil }
        let canonical: [String: Any] = ["runNonce": instance["runNonce"]!, "configDigest": instance["configDigest"]!,
            "scopes": encodedScopes.map { $0.base64EncodedString() }.sorted()]
        guard let data = try? JSONSerialization.data(withJSONObject: canonical, options: .sortedKeys), result.insert(data).inserted else { return nil }
    }
    return result
}

private func vpnFailedStopStoreBoundary(report: [String: Any], configDigest: String) -> [String: String]? {
    // A failed Box close may retain Unknown as a global or per-run disposition.
    // A complete, paired empty inventory still proves there was no TS writer.
    guard let auth = vpnTailscaleStoreExport(report: report, configDigest: configDigest, terminal: false),
          let directories = vpnTailscaleDirectoryExport(raw: report["tailscaleDirectoryScope"] as? String,
                                                        configDigest: configDigest, terminal: false, requireComplete: false),
          let authRuns = auth["instances"] as? [[String: Any]],
          let directoryRuns = directories["instances"] as? [[String: Any]],
          authRuns.count == directoryRuns.count else { return nil }
    var empty = true, complete = true
    var runs: [String: String] = [:]
    for run in authRuns {
        guard let nonce = run["runNonce"] as? String, let digest = run["configDigest"] as? String,
              let authComplete = vpnEvidenceBool(run["censusComplete"]),
              let authNodes = run["nodes"] as? [[String: Any]],
              let peer = directoryRuns.first(where: {
                  $0["runNonce"] as? String == nonce && $0["configDigest"] as? String == digest
              }), let directoryNodes = peer["nodes"] as? [[String: Any]],
              let directoryComplete = vpnEvidenceBool(peer["censusComplete"]),
              authNodes.count == directoryNodes.count else { return nil }
        if !authNodes.isEmpty {
            guard authComplete, directoryComplete,
                  run["terminal"] as? String == "SealedDrained", peer["terminal"] as? String == "SealedDrained"
            else { return nil }
        }
        empty = empty && authNodes.isEmpty
        complete = complete && authComplete && directoryComplete
        runs[nonce] = digest
        for node in authNodes {
            guard node["writerState"] as? String == "SealedDrained",
                  node["stateFileState"] as? String != "Unknown", node["profileState"] as? String != "Unknown",
                  let tag = node["tag"] as? String, let path = node["stateDirectory"] as? String,
                  directoryNodes.contains(where: {
                      ($0["tag"] as? String)?.utf8.elementsEqual(tag.utf8) == true &&
                      ($0["stateDirectory"] as? String)?.utf8.elementsEqual(path.utf8) == true &&
                      $0["writerState"] as? String == "SealedDrained" && $0["failure"] as? String == ""
                  }) else { return nil }
        }
    }
    if empty && complete && report["stopOriginalDirectoryScope"] == nil { return runs }
    // Close can downgrade an empty run's two inventories. Only the original
    // complete directory census proves the same run had no configured writers.
    guard let original = vpnTailscaleDirectoryExport(raw: report["stopOriginalDirectoryScope"] as? String,
                                                     configDigest: configDigest, terminal: false),
          let census = vpnDirectoryCensus(original), census == vpnDirectoryCensus(directories) else { return nil }
    return empty ? runs : [:]
}

/// Only a fresh original prepareStop response can mint this independent field.
/// Durable report files and ordinary stopped snapshots do not call this function.
func vpnDirectoryRetirementEvidence(profileIdentity: [String: Any]?, expectedIdentity: [String: Any],
                                    observation: [String: Any], nonce: String, stopRequestID: String,
                                    expectedGeneration: UInt64? = nil) -> [String: Any]? {
    guard !nonce.isEmpty, !stopRequestID.isEmpty, vpnIdentityMatches(expectedIdentity, profileIdentity),
          observation["observationNonce"] as? String == nonce,
          let report = observation["report"] as? [String: Any],
          vpnIdentityMatches(expectedIdentity, report["identity"] as? [String: Any]),
          report["operationRequestID"] as? String == stopRequestID,
          report["cleanupEvidence"] as? String == "CleanupUnknown",
          report["lifecycle"] as? String == "stopped", report["runtimeStopped"] as? Bool == true,
          report["cleanupError"] == nil, report["lastError"] == nil, report["uncertainSettingsGeneration"] == nil,
          let source = report["stopSourceGeneration"] as? NSNumber, source.uint64Value > 0, source.uint64Value < UInt64.max,
          let stopped = report["generation"] as? NSNumber, stopped.uint64Value == source.uint64Value + 1,
          expectedGeneration == nil || expectedGeneration == source.uint64Value,
          let digest = expectedIdentity["configDigest"] as? String,
          let original = vpnTailscaleDirectoryExport(raw: report["stopOriginalDirectoryScope"] as? String, configDigest: digest, terminal: false),
          let terminal = vpnTailscaleDirectoryExport(raw: report["tailscaleDirectoryScope"] as? String, configDigest: digest, terminal: true),
          let instances = terminal["instances"] as? [[String: Any]],
          instances.contains(where: { !($0["nodes"] as? [[String: Any]] ?? []).isEmpty }),
          let census = vpnDirectoryCensus(original), census == vpnDirectoryCensus(terminal) else { return nil }
    return ["tailscaleDirectoryRetirement": ["contractVersion": "polaris-ios-ts-directory-retirement-v1",
        "sessionID": expectedIdentity["sessionID"]!, "startRequestID": expectedIdentity["requestID"]!,
        "configDigest": digest, "sourceExtensionGeneration": source,
        "stopExtensionGeneration": stopped, "stopRequestID": stopRequestID, "observationNonce": nonce,
        "globalCleanupEvidence": "CleanupUnknown", "originalScope": original, "directoryRetirement": terminal]]
}

/// A source-pinned capability from the original no-run CommandServer. Neither
/// profile dictionaries nor generic readiness can supply this admission proof.
func vpnManagedBootstrapCapability(observation: [String: Any], expectedIdentity: [String: Any],
                                   nonce: String, expectedSource: String, root: String) -> [String: Any]? {
    guard !nonce.isEmpty, expectedSource.utf8.count == 40,
          expectedSource.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }),
          observation["contractVersion"] as? String == "polaris-ios-g4-bootstrap-v1",
          observation["observationNonce"] as? String == nonce,
          vpnIdentityMatches(expectedIdentity, observation["identity"] as? [String: Any]),
          let generation = observation["extensionGeneration"] as? NSNumber, generation.uint64Value > 0,
          let capability = observation["capability"] as? [String: Any],
          Set(capability.keys) == Set(["contractVersion", "sourceABI", "sourceIdentity", "managedRoot", "logicalRoot", "ownerNonce", "participating"]),
          capability["contractVersion"] as? String == "polaris-ts-directory-capability-v1",
          capability["sourceABI"] as? String == "polaris-g4-directory-v1",
          capability["sourceIdentity"] as? String == expectedSource,
          capability["managedRoot"] as? String == root + "/tailscale-g4-v1",
          capability["logicalRoot"] as? String == root + "/tailscale",
          capability["participating"] as? Bool == true,
          let owner = capability["ownerNonce"] as? String, owner.utf8.count == 32,
          owner.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else { return nil }
    return ["extensionGeneration": generation, "ownerNonce": owner]
}

func vpnStartOptions(sessionID: String, requestID: String, configDigest: String,
                     config: String, managed: Bool) -> [String: NSObject] {
    var options: [String: NSObject] = ["sessionID": sessionID as NSString, "requestID": requestID as NSString,
                                       "configDigest": configDigest as NSString]
    if managed { options["directoryBootstrapVersion"] = "polaris-ios-g4-bootstrap-v1" as NSString }
    else { options["configContent"] = config as NSString }
    return options
}

// Ordinary Stop dispatch requires the same bound run, independently of a live
// cleanup census. The caller reloads both the manager and its runtime intent.
func vpnMaySubmitOrdinaryStop(expected: [String: Any], actual: [String: Any]?) -> Bool {
    vpnIdentityMatches(expected, expected) && vpnIdentityMatches(expected, actual)
}

/// Serialized by the caller (the plugin uses the main queue). Stop dispatch
/// and the original worker's terminal reply have independent completion gates.
/// That reply only exists once Stop has run, so Stop starts as soon as the provider
/// has `recorded` the request; the two-second fallback covers one that never says so.
func vpnPrepareOrdinaryStop<Manager>(
    expected: [String: Any], nonce: String, stopRequestID: String, expectedGeneration: UInt64?,
    isCurrent: @escaping () -> Bool,
    schedule: (TimeInterval, @escaping () -> Void) -> Void,
    observe: (_ recorded: @escaping () -> Void, _ reply: @escaping (Data?) -> Void) throws -> Void,
    reload: @escaping (@escaping (Result<Manager, Error>) -> Void) -> Void,
    identity: @escaping (Manager) -> [String: Any]?,
    retainObservation: @escaping ([String: Any]?) -> Void,
    dispatch: @escaping (Manager) -> Void,
    failure: @escaping (Error) -> Void
) {
    var stopRequested = false
    var stopReloaded = false
    var terminalAccepted = false
    var checkingTerminal = false
    var unavailableReported = false
    var failed = false
    let fail: (Error) -> Void = { error in
        guard isCurrent(), !failed else { return }
        failed = true; failure(error)
    }
    let checkManager: (Manager) throws -> Void = { manager in
        guard vpnMaySubmitOrdinaryStop(expected: expected, actual: identity(manager)) else {
            throw NSError(domain: "Polaris.VpnStopDispatch", code: 1,
                userInfo: [NSLocalizedDescriptionKey: "CleanupUnknown: The current manager changed before Stop observation/dispatch"])
        }
    }
    let requestStop = {
        guard isCurrent(), !failed, !stopRequested else { return }
        stopRequested = true
        reload { result in
            guard isCurrent(), !failed, !stopReloaded else { return }
            stopReloaded = true
            do {
                let manager = try result.get()
                try checkManager(manager)
                dispatch(manager)
            } catch { fail(error) }
        }
    }
    let receive: (Data?) -> Void = { data in
        guard isCurrent(), !failed, !terminalAccepted, !checkingTerminal else { return }
        if !nonce.isEmpty, !stopRequestID.isEmpty, let data,
           let candidate = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           candidate["observationNonce"] as? String == nonce,
           let report = candidate["report"] as? [String: Any],
           vpnIdentityMatches(expected, report["identity"] as? [String: Any]),
           report["operationRequestID"] as? String == stopRequestID,
           ["stopped", "uncertain"].contains(report["lifecycle"] as? String ?? ""),
           report["runtimeStopped"] as? Bool == true,
           let source = report["stopSourceGeneration"] as? NSNumber,
           source.uint64Value > 0, source.uint64Value < UInt64.max,
           let stopped = report["generation"] as? NSNumber, stopped.uint64Value == source.uint64Value + 1,
           expectedGeneration == nil || expectedGeneration == source.uint64Value {
            checkingTerminal = true
            var observedManager = false
            // Re-load again for the reply: the manager may have changed since
            // the fallback dispatched Stop to the original connection.
            reload { result in
                guard isCurrent(), !failed, !observedManager else { return }
                observedManager = true
                do {
                    try checkManager(result.get())
                    terminalAccepted = true
                    // Retain original terminal errors/Unknown unchanged. Only
                    // the existing strict retirement validators can mint proof.
                    retainObservation(candidate)
                } catch { fail(error) }
            }
        } else if !unavailableReported {
            unavailableReported = true
            retainObservation(nil)
        }
        requestStop()
    }
    schedule(2, requestStop)
    do { try observe(requestStop, receive) } catch { receive(nil) }
}
