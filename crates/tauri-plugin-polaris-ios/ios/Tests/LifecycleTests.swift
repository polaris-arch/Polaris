import CryptoKit
import Darwin
import Foundation

@main
struct LifecycleTests {
    private final class NativeSettings: NSObject { let value: String; init(_ value: String) { self.value = value } }
    private static func reloadStoreCohortCases() {
        let document = """
        {"contractVersion":"polaris-ts-startup-cohort-v1","censusComplete":true,
         "parent":{"runNonce":"parent","configDigest":"reload"},
         "initialChildren":[{"runNonce":"child","configDigest":"effective"}]}
        """
        let runs = TunnelReloadStoreRuns(generation: 2, document: document, inputDigest: "reload")
        assert(runs?.parent.runNonce == "parent" && runs?.generation == 2)
        assert(runs?.initialChildren.first?.runNonce == "child")
        assert(TunnelReloadStoreRuns(generation: 2, document: document, inputDigest: "effective") == nil)
    }
    private static func tailnetRouteSourceAuthorityCases() {
        let hostInstance = "1800000000000000010"
        let providerInstance = "1800000000000000020"
        let source = TailnetRouteSourceProof(instance: hostInstance, revision: "7", digests: ["tailnet-a": "digest"])
        func snapshot(_ instance: String, revision: String = "7", kind: String = "managed-source",
                      tag: String = "tailnet-a", digest: String = "digest", closed: Bool = false) -> Data {
            Data("""
            {"instance_started_at_unix_nano":"\(instance)","rule_sets":[
              {"tag":"\(tag)","active_digest":"\(digest)","revision":"\(revision)","watcher_state":"\(kind)","closed":\(closed)}
            ]}
            """.utf8)
        }
        assert(source.matches(snapshot(hostInstance)))
        let providerStatus = snapshot(providerInstance)
        let localProof = source.bindToProvider(providerStatus, appliedRevision: "7")
        assert(localProof?.instance == providerInstance && localProof?.matches(providerStatus) == true)
        assert(localProof?.matches(snapshot("1800000000000000030")) == false) // Same bytes, new local instance at commit.
        assert(source.bindToProvider(providerStatus, appliedRevision: "8") == nil)
        assert(source.bindToProvider(snapshot(providerInstance, revision: "8"), appliedRevision: "7") == nil)
        assert(source.bindToProvider(snapshot(providerInstance, tag: "tailnet-b"), appliedRevision: "7") == nil)
        assert(source.bindToProvider(snapshot(providerInstance, digest: "changed"), appliedRevision: "7") == nil)
        assert(source.bindToProvider(snapshot(providerInstance, closed: true), appliedRevision: "7") == nil)
        let missingHost = TailnetRouteSourceProof(instance: "0", revision: "7", digests: source.digests)
        assert(missingHost.bindToProvider(providerStatus, appliedRevision: "7") == nil)

        let watcher = TailnetRouteSourceProof(instance: hostInstance, revision: nil, digests: source.digests)
        let watchingStatus = snapshot(providerInstance, revision: "3", kind: "watching")
        let localWatcher = watcher.bindToProvider(watchingStatus, appliedRevision: "7")
        assert(localWatcher?.instance == providerInstance && localWatcher?.matches(watchingStatus) == true)
        assert(source.bindToProvider(watchingStatus, appliedRevision: "7") == nil)
        assert(watcher.bindToProvider(providerStatus, appliedRevision: "7") == nil)
    }

    private static func nativeTunTransactionCases() throws {
        // The SDK's installed address/mask and the Core's canonical CIDR
        // must describe the same network before any native route replacement.
        let v4 = VpnRoutePrefix("100.64.0.0/10")
        assert(v4?.address == "100.64.0.0" && v4?.ipv4Mask == "255.192.0.0")
        assert(v4 == VpnRoutePrefix(address: "100.95.1.9", ipv4Mask: "255.192.0.0"))
        let v6 = VpnRoutePrefix("fd7a:115c:a1e0::/48")
        assert(v6 != nil && v6 == VpnRoutePrefix(address: "fd7a:115c:a1e0:0:0:0:0:1", length: 48))
        assert(v6?.address == "fd7a:115c:a1e0::")
        assert(VpnRoutePrefix(address: "100.64.0.0", ipv4Mask: "255.0.255.0") == nil)
        assert(VpnRoutePrefix("::1/129") == nil)
        typealias Owner = TunnelNativeTunOwner<NativeSettings>
        let owner = Owner()
        let firstNetwork = NativeSettings("old")
        let nextNetwork = NativeSettings("new")
        var active = true
        var published: [String: Bool] = [:]
        var effects: [String] = []
        var closed: [Int32] = []
        var sequence: Int32 = 100
        var cached: NativeSettings?
        let accepts: (UInt64) -> Bool = { active && $0 == 7 }
        let apply: (NativeSettings?, UInt64) throws -> Void = { settings, token in
            assert(token == 7)
            if effects == ["old"] { assert(closed == [101]) } // Old custody cannot pollute utun scan.
            if effects == ["old", "new"] { assert(closed == [101, 102]) } // Candidate closed before restore scan.
            effects.append(settings?.value ?? "nil")
        }
        let acquire: () throws -> TunnelNativeTunFile = {
            sequence += 1; let fd = sequence
            return TunnelNativeTunFile(fd, check: { assert(!closed.contains(fd)) }, dispose: { closed.append(fd) })
        }
        let cache: (NativeSettings?) -> Void = { cached = $0 }
        let first = try owner.allocate("old-owner", token: 7, network: firstNetwork, snapshot: nil,
                                       previous: nil, published: { published["old"] == true })
        assert(effects.isEmpty && owner.blocksSettingsChanges)
        try owner.prepare(first, accepts: accepts, apply: apply, acquire: acquire, cache: cache)
        try owner.validate(first, accepts: accepts)
        assert(owner.blocksSettingsChanges) // Validate cannot release the publication lease.
        let firstFD = owner.descriptor(first, accepts: accepts)
        assert(firstFD == 101 && cached === firstNetwork)
        published["old"] = true
        published["old"] = false // Actual Core order: suspend/join BEFORE NewSession; no intervening getter.
        let next = try owner.allocate("next-owner", token: 7, network: nextNetwork, snapshot: firstNetwork,
                                      previous: first, published: { published["next"] == true })
        do {
            _ = try owner.allocate("foreign", token: 7, network: nextNetwork, snapshot: firstNetwork,
                                   previous: first, published: { false })
            assertionFailure("Concurrent native owner admitted")
        } catch {}
        try owner.prepare(next, accepts: accepts, apply: apply, acquire: acquire, cache: cache)
        try owner.validate(next, accepts: accepts)
        try owner.abort(next, accepts: accepts, apply: apply, acquire: acquire, cache: cache)
        try owner.abort(next, accepts: accepts, apply: apply, acquire: acquire, cache: cache)
        assert(effects == ["old", "new", "old"])
        assert(cached === firstNetwork)
        assert(owner.descriptor(first, accepts: accepts) == 103) // Restored actual FD, never old fd number.
        assert(closed == [101, 102])
        assert(owner.blocksSettingsChanges)
        try owner.validate(first, accepts: accepts) // preFD validation still owns restoration lease.
        assert(owner.blocksSettingsChanges && !owner.settingsArePublished)
        try owner.validate(first, accepts: accepts) // post-stack validation alone cannot publish.
        assert(owner.blocksSettingsChanges)
        published["old"] = true // Core's actual restored-stack publication.
        assert(!owner.blocksSettingsChanges && owner.settingsArePublished)
        published["old"] = false // A later replacement also allocates after the real suspension.
        let committed = try owner.allocate("committed", token: 7, network: nextNetwork, snapshot: firstNetwork,
                                           previous: first, published: { published["commit"] == true })
        try owner.prepare(committed, accepts: accepts, apply: apply, acquire: acquire, cache: cache)
        try owner.validate(committed, accepts: accepts)
        published["commit"] = true
        assert(!owner.blocksSettingsChanges)
        try owner.retire(first, accepts: accepts, apply: apply, cache: cache)
        assert(effects.last == "new") // Old retirement cannot clear newer settings.
        assert(owner.descriptor(committed, accepts: accepts) == 104)
        published["commit"] = false // Core suspends again before Retire on Stop.
        active = false; owner.revoke()
        try owner.retire(committed, accepts: accepts, apply: apply, cache: cache)
        try owner.retire(committed, accepts: accepts, apply: apply, cache: cache)
        assert(effects.last == "new") // NE Stop owns OS clearing; custody only.
        assert(closed == [101, 102, 103, 104] && !owner.hasSessions)

        let noEffect = Owner()
        let allocated = try noEffect.allocate("allocated", token: 7, network: firstNetwork, snapshot: nil,
                                               previous: nil, published: { false })
        noEffect.revoke()
        let beforeAllocationAbort = effects.count
        try noEffect.abort(allocated, accepts: { _ in false }, apply: apply, acquire: acquire, cache: cache)
        assert(!noEffect.hasSessions && effects.count == beforeAllocationAbort)

        // A returned Prepare error remains owned until actual Abort restores it.
        let failed = Owner()
        let failedSession = try failed.allocate("failed", token: 7, network: nextNetwork, snapshot: nil,
                                               previous: nil, published: { false })
        var failedOnce = false
        do {
            try failed.prepare(failedSession, accepts: { _ in true }, apply: { _, _ in
                failedOnce = true; throw NSError(domain: "fixture", code: 1)
            }, acquire: acquire, cache: cache)
            assertionFailure("Expected actual apply error")
        } catch {}
        assert(failedOnce && failed.hasSessions && failed.blocksSettingsChanges)
        try failed.abort(failedSession, accepts: { _ in true }, apply: apply, acquire: acquire, cache: cache)
        assert(!failed.hasSessions && effects.last == "nil")

        // A failed compensation remains sticky and owns the exact candidate,
        // even after a repeated Abort or Retire; no successor can reuse it.
        let rollback = Owner()
        let partial = try rollback.allocate("partial", token: 7, network: nextNetwork, snapshot: nil,
                                            previous: nil, published: { false })
        try rollback.prepare(partial, accepts: { _ in true }, apply: apply, acquire: acquire, cache: cache)
        let retainedFD = rollback.descriptor(partial, accepts: { _ in true })
        var restorationCalls = 0
        let failRestore: (NativeSettings?, UInt64) throws -> Void = { _, _ in
            restorationCalls += 1; throw NSError(domain: "restore", code: 1)
        }
        do { try rollback.abort(partial, accepts: { _ in true }, apply: failRestore, acquire: acquire, cache: cache); assertionFailure() } catch {}
        do { try rollback.abort(partial, accepts: { _ in true }, apply: failRestore, acquire: acquire, cache: cache); assertionFailure() } catch {}
        do { try rollback.retire(partial, accepts: { _ in true }, apply: apply, cache: cache); assertionFailure() } catch {}
        assert(restorationCalls == 1 && closed.filter { $0 == retainedFD }.count == 1)
        assert(rollback.hasSessions && rollback.blocksSettingsChanges && !rollback.settingsArePublished)

        // Revocation after actual apply cannot borrow a new token for rollback.
        let stopped = Owner()
        var oldTokenAccepted = true
        let stopping = try stopped.allocate("stopping", token: 7, network: nextNetwork, snapshot: nil,
                                            previous: nil, published: { false })
        do {
            try stopped.prepare(stopping, accepts: { _ in oldTokenAccepted }, apply: { _, _ in
                oldTokenAccepted = false; stopped.revoke()
            }, acquire: acquire, cache: cache)
            assertionFailure("Revoked native owner became ready")
        } catch {}
        let stopEffects = effects.count
        do { try stopped.abort(stopping, accepts: { _ in true }, apply: apply, acquire: acquire, cache: cache); assertionFailure() } catch {}
        assert(stopped.hasSessions && stopped.blocksSettingsChanges && effects.count == stopEffects)

        // Timeout is callback debt, never a join, and Abort cannot borrow a
        // superseding provider generation to restore an old settings snapshot.
        let uncertain = Owner()
        let lateNativeCallback = TunnelSettingsCompletion()
        let held = try uncertain.allocate("uncertain", token: 7, network: nextNetwork, snapshot: nil,
                                          previous: nil, published: { false })
        do {
            try uncertain.prepare(held, accepts: { _ in true }, apply: { _, _ in try lateNativeCallback.wait(seconds: 0) },
                                  acquire: acquire, cache: cache)
            assertionFailure("Expected timeout")
        } catch {}
        let before = effects.count
        do { try uncertain.abort(held, accepts: { _ in true }, apply: apply, acquire: acquire, cache: cache); assertionFailure() } catch {}
        do { try uncertain.retire(held, accepts: { _ in true }, apply: apply, cache: cache); assertionFailure() } catch {}
        assert(uncertain.hasSessions && uncertain.blocksSettingsChanges && effects.count == before)
        do {
            _ = try uncertain.allocate("successor", token: 8, network: firstNetwork, snapshot: nil,
                                       previous: nil, published: { false })
            assertionFailure("Uncertain owner replaced")
        } catch {}
        assert(lateNativeCallback.callbackPending && lateNativeCallback.timedOut)
        assert(lateNativeCallback.finish(nil)) // Real late return settles callback ownership only.
        assert(!lateNativeCallback.callbackPending)
        do { try uncertain.abort(held, accepts: { _ in true }, apply: apply, acquire: acquire, cache: cache); assertionFailure() } catch {}
        do { try uncertain.retire(held, accepts: { _ in true }, apply: apply, cache: cache); assertionFailure() } catch {}
        assert(uncertain.hasSessions && uncertain.blocksSettingsChanges && effects.count == before)
    }

    /// Exercise the production owner methods in Core's actual method order.
    /// Inert apply/FD closures prove ownership decisions only, never NE/native IO.
    private static func suspendedNativeTunLeaseCases() throws {
        typealias Owner = TunnelNativeTunOwner<NativeSettings>
        let network = NativeSettings("held")
        let accepts: (UInt64) -> Bool = { $0 == 7 }
        let unexpectedApply: (NativeSettings?, UInt64) throws -> Void = { _, _ in assertionFailure("No new native effect expected") }
        let unexpectedAcquire: () throws -> TunnelNativeTunFile = { assertionFailure("No new descriptor expected"); throw NSError(domain: "unexpected-acquire", code: 1) }

        // Publish -> Suspend -> revoke -> Retire, with no intervening getter or
        // other native callback observing Published=true. Close custody once;
        // NE Stop owns OS settings and no native publication is invented.
        let stopped = Owner()
        var publication = false
        var closes = 0
        var writes = 0
        let original = try stopped.allocate("same-id", token: 7, network: network, snapshot: nil,
                                           previous: nil, published: { publication })
        try stopped.prepare(original, accepts: accepts, apply: { _, _ in writes += 1 },
                            acquire: { TunnelNativeTunFile(301, check: {}, dispose: { closes += 1 }) }, cache: { _ in })
        try stopped.validate(original, accepts: accepts)
        publication = true
        publication = false
        stopped.revoke()
        try stopped.retire(original, accepts: { _ in false }, apply: unexpectedApply, cache: { _ in assertionFailure() })
        try stopped.retire(original, accepts: { _ in false }, apply: unexpectedApply, cache: { _ in assertionFailure() })
        assert(closes == 1 && writes == 1 && !stopped.hasSessions)
        assert(stopped.descriptor(original, accepts: accepts) == -1)
        do { try stopped.validate(original, accepts: accepts); assertionFailure("Retired owner resurrected") } catch {}

        // Consecutive successful replacements follow Suspend -> NewSession,
        // and predecessor Retire must never clear its successor's settings.
        let replacements = Owner()
        var publications: [String: Bool] = [:]
        var previous: Owner.Session?
        var previousNetwork: NativeSettings?
        var replacementCloses: [Int32] = []
        var replacementEffects: [String] = []
        for index in 0...2 {
            let key = "replacement-\(index)"
            let candidateNetwork = NativeSettings(key)
            if let previous { publications[previous.ownerID] = false }
            let candidate = try replacements.allocate(key, token: 7, network: candidateNetwork,
                snapshot: previousNetwork, previous: previous, published: { publications[key] == true })
            let fd = Int32(501 + index)
            try replacements.prepare(candidate, accepts: accepts,
                apply: { settings, _ in replacementEffects.append(settings?.value ?? "nil") },
                acquire: { TunnelNativeTunFile(fd, check: { assert(!replacementCloses.contains(fd)) },
                    dispose: { replacementCloses.append(fd) }) }, cache: { _ in })
            try replacements.validate(candidate, accepts: accepts)
            publications[key] = true
            if let previous {
                try replacements.retire(previous, accepts: accepts, apply: unexpectedApply, cache: { _ in assertionFailure() })
            }
            assert(replacements.descriptor(candidate, accepts: accepts) == fd)
            previous = candidate; previousNetwork = candidateNetwork
        }
        publications[previous!.ownerID] = false
        replacements.revoke()
        try replacements.retire(previous!, accepts: { _ in false }, apply: unexpectedApply, cache: { _ in assertionFailure() })
        assert(replacementCloses == [501, 502, 503])
        assert(replacementEffects == ["replacement-0", "replacement-1", "replacement-2"])
        assert(!replacements.hasSessions)

        // Identical public owner IDs and fd numbers from a different provider
        // cannot authorize allocation, validation, or the trusted Retire path.
        let foreign = Owner()
        let foreignSession = try foreign.allocate("same-id", token: 7, network: network, snapshot: nil,
                                                 previous: nil, published: { false })
        var foreignCloses = 0
        try foreign.prepare(foreignSession, accepts: accepts, apply: { _, _ in },
                            acquire: { TunnelNativeTunFile(301, check: {}, dispose: { foreignCloses += 1 }) }, cache: { _ in })
        let stranger = Owner()
        do { _ = try stranger.allocate("successor", token: 7, network: network, snapshot: nil,
                                      previous: foreignSession, published: { false }); assertionFailure() } catch {}
        do { try stranger.validate(foreignSession, accepts: accepts); assertionFailure() } catch {}
        do { try stranger.retire(foreignSession, accepts: accepts, apply: unexpectedApply, cache: { _ in }); assertionFailure() } catch {}
        assert(foreignCloses == 0 && foreign.descriptor(foreignSession, accepts: accepts) == 301)
        try foreign.abort(foreignSession, accepts: accepts, apply: { _, _ in }, acquire: unexpectedAcquire, cache: { _ in })
        assert(foreignCloses == 1 && !foreign.hasSessions)

        // Both allocation rejection and allocated/no-effect Abort leave the
        // original descriptor/settings untouched. Having observed publication
        // previously must not prevent Core's later suspended-old Validate.
        for allocatedThenAborted in [false, true] {
            let owner = Owner()
            var published = false
            var effects = 0
            var closed = 0
            let first = try owner.allocate("accepted", token: 7, network: network, snapshot: nil,
                                           previous: nil, published: { published })
            try owner.prepare(first, accepts: accepts, apply: { _, _ in effects += 1 },
                              acquire: { TunnelNativeTunFile(401, check: { assert(closed == 0) }, dispose: { closed += 1 }) }, cache: { _ in })
            try owner.validate(first, accepts: accepts)
            published = true
            assert(!owner.blocksSettingsChanges) // This branch deliberately exercised the old observation path.
            published = false // Actual Core Stage suspends before the failing candidate allocation.
            if allocatedThenAborted {
                let candidate = try owner.allocate("no-effect", token: 7, network: NativeSettings("candidate"), snapshot: network,
                                                   previous: first, published: { false })
                try owner.abort(candidate, accepts: accepts, apply: unexpectedApply, acquire: unexpectedAcquire, cache: { _ in assertionFailure() })
                try owner.abort(candidate, accepts: accepts, apply: unexpectedApply, acquire: unexpectedAcquire, cache: { _ in assertionFailure() })
            } else {
                do { _ = try owner.allocate("", token: 7, network: NativeSettings("candidate"), snapshot: network,
                                            previous: first, published: { false }); assertionFailure("Invalid allocation accepted") } catch {}
            }
            try owner.validate(first, accepts: accepts) // Real preFD reopening of the old physical.
            assert(owner.descriptor(first, accepts: accepts) == 401)
            assert(owner.blocksSettingsChanges && !owner.settingsArePublished)
            try owner.validate(first, accepts: accepts) // Real post-stack publication preparation.
            assert(owner.blocksSettingsChanges && effects == 1 && closed == 0)
            published = true // Only Core's completed old-stack publication releases this lease.
            assert(!owner.blocksSettingsChanges && owner.settingsArePublished)
            published = false
            owner.revoke()
            try owner.retire(first, accepts: { _ in false }, apply: unexpectedApply, cache: { _ in })
            assert(closed == 1 && !owner.hasSessions)
        }
    }

    static func profileReuseCases() throws {
        let a = TunnelIdentity(sessionID: "session-a", requestID: "start-a", configDigest: String(repeating: "a", count: 64))
        let b = TunnelIdentity(sessionID: "session-b", requestID: String(repeating: "3", count: 32), configDigest: String(repeating: "b", count: 64))
        func values(_ identity: TunnelIdentity) -> [String: Any] {
            ["sessionID": identity.sessionID, "requestID": identity.requestID, "configDigest": identity.configDigest]
        }
        let anchor = values(a)
        let next = values(b)
        let old: [String: Any] = ["requestID": a.requestID, "pending": false]
        let submitted = vpnRunIntent(profile: anchor, run: next)
        let prepared = vpnRunIntent(profile: anchor, run: next, unsubmitted: true)
        let pending: [String: Any] = ["requestID": b.requestID, "pending": true, "previousPreferenceIntent": old]
        func decode(_ record: [String: Any]) throws -> TunnelStartIntentRecord {
            try JSONDecoder().decode(TunnelStartIntentRecord.self, from: JSONSerialization.data(withJSONObject: record))
        }

        // App/Core replacement preserves the original profile and its real
        // legacy run. A subsequent start binds a new runtime to the same anchor.
        assert(vpnIdentityMatches(anchor, vpnRuntimeIdentity(profile: anchor, preference: old)))
        assert(vpnIdentityMatches(next, vpnRuntimeIdentity(profile: anchor, preference: submitted)))
        assert(vpnRuntimeIdentity(profile: next, preference: submitted) == nil)
        for invalid in [nil, pending, prepared, ["requestID": b.requestID, "pending": false],
                        ["requestID": a.requestID, "pending": false, "runIdentity": next], ["pending": "unreadable"]] {
            assert(vpnRuntimeIdentity(profile: anchor, preference: invalid) == nil)
        }
        let admitted = try decode(submitted)
        let firstSave = vpnRunIntent(profile: anchor, run: anchor, unsubmitted: true)
        let notSent = try decode(firstSave)
        assert(vpnIdentityMatches(anchor, vpnRuntimeIdentity(profile: anchor, preference: firstSave)))
        assert(admitted.authorizes(profile: a, run: b))
        assert(!admitted.authorizes(profile: a, run: a))
        assert(!admitted.authorizes(profile: b, run: b))
        assert(!notSent.authorizes(profile: a, run: a))
        assert((try? decode(old)) == nil && (try? decode(pending)) == nil)

        // Once B is submitted, A's old terminal can authorize neither an
        // ordinary Stop of B nor any exact A receipt presented as B.
        let predecessorDigest = String(repeating: "d", count: 64)
        assert(vpnRecoveryReportMatches(run: anchor, preference: old, predecessor: anchor, reportDigest: predecessorDigest))
        assert(!vpnRecoveryReportMatches(run: next, preference: submitted, predecessor: anchor, reportDigest: predecessorDigest))
        var recovery = submitted
        recovery["predecessorReportDigest"] = predecessorDigest
        assert(vpnRecoveryReportMatches(run: next, preference: recovery, predecessor: anchor, reportDigest: predecessorDigest))
        assert(!vpnRecoveryReportMatches(run: next, preference: recovery, predecessor: anchor, reportDigest: b.configDigest))
        assert(!vpnRecoveryReportMatches(run: next, preference: recovery, predecessor: ["requestID": a.requestID], reportDigest: predecessorDigest))
        assert(vpnIdentityMatches(next, vpnRuntimeIdentity(profile: anchor, preference: recovery)))
        let retryEvidence = vpnSessionEvidence(profileIdentity: next, report: ["identity": anchor, "runtimeStopped": true])
        assert(retryEvidence["runtimeStopped"] == nil && retryEvidence["ownership"] as? String == "profileMatchedUnattested")
        var wrongRequest = recovery
        wrongRequest["requestID"] = "another-start"
        assert(!vpnRecoveryReportMatches(run: next, preference: wrongRequest, predecessor: anchor, reportDigest: predecessorDigest))
        assert(vpnUnpublishedRecoveryMatches(run: next, preference: recovery, predecessor: anchor, reportDigest: predecessorDigest))
        assert(!vpnUnpublishedRecoveryMatches(run: next, preference: recovery, predecessor: next, reportDigest: predecessorDigest))
        assert(!vpnUnpublishedRecoveryMatches(run: next, preference: recovery, predecessor: anchor, reportDigest: b.configDigest))
        assert(!vpnUnpublishedRecoveryMatches(run: next, preference: submitted, predecessor: anchor, reportDigest: predecessorDigest))
        let pendingRecovery = try decode(recovery)
        assert(pendingRecovery.authorizes(profile: a, run: b))
        assert(!pendingRecovery.authorizes(profile: a, run: a))
        recovery["recoveryStartFenced"] = true
        let fenced = try decode(recovery)
        assert(!fenced.authorizes(profile: a, run: b))
        assert(!fenced.authorizes(profile: a, run: a))
        assert(vpnRecoveryReportMatches(run: next, preference: recovery, predecessor: anchor, reportDigest: predecessorDigest))
        assert(vpnIdentityMatches(next, vpnRuntimeIdentity(profile: anchor, preference: recovery)))
        let failedStart = VpnStartIntent(b.requestID)
        failedStart.submitted(next)
        failedStart.finish()
        assert(failedStart.noStoreTerminal() == nil && failedStart.mayStop(next))
        let c = TunnelIdentity(sessionID: "session-c", requestID: "start-c", configDigest: b.configDigest)
        var superseding = vpnRunIntent(profile: anchor, run: values(c))
        superseding["predecessorReportDigest"] = predecessorDigest
        let latest = try decode(superseding)
        assert(latest.authorizes(profile: a, run: c))
        assert(!latest.authorizes(profile: a, run: b))

        let current = vpnRuntimeIdentity(profile: anchor, preference: submitted)
        assert(!vpnMaySubmitOrdinaryStop(expected: anchor, actual: current))
        let oldReport: [String: Any] = ["identity": anchor, "lifecycle": "stopped", "runtimeStopped": true, "generation": 2,
                                        "cleanupEvidence": "CleanupUnknown", "operationRequestID": "stop-a", "stopSourceGeneration": 1]
        let failedSave: [String: Any] = ["requestID": b.requestID, "pending": false]
        assert(vpnIsLegacyFailedProfileSave(profile: anchor, preference: failedSave))
        assert(vpnRuntimeIdentity(profile: anchor, preference: failedSave) == nil)
        assert(!vpnMaySubmitOrdinaryStop(expected: anchor,
            actual: vpnRuntimeIdentity(profile: anchor, preference: failedSave)))
        assert(vpnTerminalReportConfirmsStop(identity: anchor, report: oldReport, status: 1, stopRequestID: "stop-a"))
        assert(!vpnTerminalReportConfirmsStop(identity: next, report: oldReport, status: 1, stopRequestID: "stop-a"))
        assert(!vpnTerminalReportConfirmsStop(identity: anchor, report: oldReport, status: 3, stopRequestID: "stop-a"))
        assert(!vpnTerminalReportConfirmsStop(identity: anchor, report: oldReport, status: 1, stopRequestID: "stop-b"))
        for (key, value) in [("cleanupError", "Core close failed" as Any), ("lastError", "Stop timed out"),
                             ("uncertainSettingsGeneration", 1), ("generation", 3), ("runtimeStopped", 1)] {
            var incomplete = oldReport
            incomplete[key] = value
            assert(!vpnTerminalReportConfirmsStop(identity: anchor, report: incomplete, status: 1, stopRequestID: "stop-a"), key)
        }
        var currentSaveFailure = failedSave
        currentSaveFailure["operation"] = "save"
        for preference in [nil, pending, submitted, old, currentSaveFailure] {
            assert(!vpnIsLegacyFailedProfileSave(profile: anchor, preference: preference))
        }
        var evidence = vpnSessionEvidence(profileIdentity: current, report: oldReport, stopRequestID: "stop-b")
        evidence.merge(["status": 1, "active": false, "running": false]) { _, value in value }
        assert(!vpnIdempotentStopIsConfirmed(evidence: evidence, expectedGeneration: 1))
    }

    private static func providerWitnessCases(identity: [String: Any], report: [String: Any], parentRun: [String: Any]) throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: directory) }
        let path = directory.appendingPathComponent(TunnelProviderWitness.leafName).path
        guard mkfifo(path, 0o600) == 0, let witness = TunnelProviderWitness.at(path) else { throw POSIXError(.EIO) }
        let first = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC)
        let second = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC)
        guard first >= 0, second >= 0 else { throw POSIXError(.EIO) }

        var recorded = report
        recorded["cleanupEvidence"] = "CleanupUnknown"
        assert(!vpnWitnessedProviderExit(identity: identity, report: recorded, directory: directory))
        recorded["providerWitness"] = ["device": witness.device, "inode": witness.inode]
        assert(!vpnWitnessedProviderExit(identity: identity, report: recorded, directory: directory))
        let originalPreference = vpnRunIntent(profile: identity, run: identity)
        assert(vpnRemovedProfileRunEnd(preference: originalPreference, report: recorded, directory: directory) == nil)
        var stopped = report
        stopped["lifecycle"] = "stopped"
        stopped["runtimeStopped"] = true
        stopped["generation"] = 2
        stopped["stopSourceGeneration"] = 1
        assert(vpnRemovedProfileRunEnd(preference: originalPreference, report: stopped,
                                       directory: directory)?["requestId"] as? String == identity["requestID"] as? String)
        assert(!witness.hasNoReaders(at: path))
        Darwin.close(first)
        assert(!vpnWitnessedProviderExit(identity: identity, report: recorded, directory: directory))
        assert(!witness.hasNoReaders(at: path))
        Darwin.close(second)
        assert(vpnWitnessedProviderExit(identity: identity, report: recorded, directory: directory))
        let ended = vpnRemovedProfileRunEnd(preference: originalPreference, report: recorded, directory: directory)
        assert(ended?["requestId"] as? String == identity["requestID"] as? String)
        assert(ended?["cleanupEvidence"] as? String == "RemovedProfileRunEnded")
        assert(ended?["runtimeStopped"] == nil)
        var otherRun = identity
        otherRun["requestID"] = "replacement-request"
        assert(vpnRemovedProfileRunEnd(preference: vpnRunIntent(profile: identity, run: otherRun),
                                       report: recorded, directory: directory) == nil)
        assert(witness.hasNoReaders(at: path))
        assert(!vpnIdempotentStopIsConfirmed(evidence: recorded, expectedGeneration: nil))
        // A retained server that failed before constructing a run produces an
        // original empty auth inventory and no directory terminal.
        var failed = recorded
        failed["lifecycle"] = "failed"
        failed["runtimeStopped"] = true
        failed["lastError"] = "start failed before service construction"
        failed["tailscaleDirectoryScope"] = nil
        failed["tailscaleStoreScope"] = """
        {"contractVersion":"polaris-ts-auth-writer-retirement-v1","globalCleanupEvidence":"CleanupUnknown","instances":[]}
        """
        assert(vpnWitnessedProviderExit(identity: identity, report: failed, directory: directory))
        assert(!vpnMayReuseProfileAfterProviderExit(identity: identity, report: failed))
        assert(!vpnIdempotentStopIsConfirmed(evidence: failed, expectedGeneration: nil))
        let stillAlive = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC)
        assert(stillAlive >= 0)
        assert(!vpnWitnessedProviderExit(identity: identity, report: failed, directory: directory))
        Darwin.close(stillAlive)
        let stopIntent = directory.appendingPathComponent("vpn-stop-intent.json")
        var sameRunStop = identity; sameRunStop["stopRequestID"] = "same-run-stop"
        try JSONSerialization.data(withJSONObject: sameRunStop).write(to: stopIntent)
        let stopsClear = try vpnRecoveryStopsClear(in: directory, for: [identity])
        assert(!stopsClear)
        // Match the real Stop worker after the Core close returned an error.
        let stopOwner = TunnelIdentity(sessionID: identity["sessionID"] as! String,
                                       requestID: identity["requestID"] as! String, configDigest: identity["configDigest"] as! String)
        let stoppedLifecycle = TunnelLifecycle()
        let source = try stoppedLifecycle.start(stopOwner, witness: witness)
        try admitRuntimeFixture(stoppedLifecycle, generation: source)
        stoppedLifecycle.retainTailscaleDirectoryScope(report["tailscaleDirectoryScope"] as! String, identity: stopOwner)
        assert(stoppedLifecycle.complete(source, phase: "running", stopped: false))
        assert(stoppedLifecycle.prepareStop(identity: stopOwner, requestID: "same-run-stop", expectedGeneration: source))
        let stopGeneration = stoppedLifecycle.stop()!
        stoppedLifecycle.retainCleanupFailure(coreClose: "Core close failed", nativeReset: "TUN custody uncertain")
        func export(_ contract: String, _ run: [String: Any]) throws -> String {
            String(decoding: try JSONSerialization.data(withJSONObject: [
                "contractVersion": contract, "globalCleanupEvidence": "CleanupUnknown", "instances": [run]
            ]), as: UTF8.self)
        }
        let directoryContract = "polaris-ts-directory-retirement-v1"
        let authContract = "polaris-ts-auth-writer-retirement-v1"
        stoppedLifecycle.retainTailscaleStoreScope(try export(authContract, parentRun), identity: stopOwner)
        stoppedLifecycle.retainTailscaleDirectoryScope(try export(directoryContract, parentRun), identity: stopOwner, terminal: true)
        assert(stoppedLifecycle.complete(stopGeneration, phase: "stopped", stopped: true, cleanup:
            TunnelCleanupStages(coreClose: .failed, nativeReset: TunnelNativeReset(settingsCallbackPending: false, tunCustodyUncertain: true))))
        let failedStopReport = try JSONSerialization.jsonObject(with: JSONEncoder().encode(stoppedLifecycle.report())) as! [String: Any]
        let failedStopDigest = String(repeating: "e", count: 64)
        func proof(_ value: [String: Any]) -> VpnFailedStopRecovery? {
            VpnFailedStopRecovery(report: value, reportDigest: failedStopDigest, directory: directory)
        }
        guard let recover = proof(failedStopReport) else { throw POSIXError(.EIO) }
        var projected = vpnSessionEvidence(profileIdentity: identity, report: failedStopReport, stopRequestID: "same-run-stop")
        projected.merge(["status": 1, "active": false, "running": false, "lastError": "old host Stop failed"]) { _, new in new }
        projected = recover.startEvidence(projected)
        assert(projected["cleanupEvidence"] as? String == vpnProfileReusableAfterFailedStop)
        assert(projected["providerRecoveryDigest"] as? String == failedStopDigest && projected["lastError"] == nil)
        assert(projected["stopCleanupFailed"] as? Bool == true && projected["cleanupError"] is String)
        assert(projected["tailscaleStoreScope"] == nil)
        assert(projected["failedStopEmptyRuns"] as? [String: String] == [parentRun["runNonce"] as! String: stopOwner.configDigest])
        assert(recover.startEvidence(["ownership": "profileMatchedUnattested"])["failedStopEmptyRuns"] == nil)
        assert(!vpnIdempotentStopIsConfirmed(evidence: projected, expectedGeneration: source))
        assert(!vpnWitnessedProviderExit(identity: identity, report: failedStopReport, directory: directory))

        var nextOwner = identity
        nextOwner["sessionID"] = "failed-stop-successor"; nextOwner["requestID"] = "failed-stop-start"
        var submission = vpnRunIntent(profile: identity, run: nextOwner)
        submission["predecessorReportDigest"] = failedStopDigest
        func activates(_ preference: [String: Any]) -> Bool {
            (try? recover.permitsActivation(in: directory, preference: preference, run: nextOwner)) == true
        }
        assert(activates(submission))
        var changedSubmission = submission
        changedSubmission["recoveryStartFenced"] = true
        assert(!activates(changedSubmission))
        changedSubmission = submission
        changedSubmission["predecessorReportDigest"] = String(repeating: "f", count: 64)
        assert(!activates(changedSubmission))
        var changedStop = sameRunStop
        changedStop["stopRequestID"] = "different-stop"
        try JSONSerialization.data(withJSONObject: changedStop).write(to: stopIntent)
        assert(proof(failedStopReport) == nil && !activates(submission))
        try JSONSerialization.data(withJSONObject: sameRunStop).write(to: stopIntent)
        let reader = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC)
        assert(reader >= 0)
        assert(proof(failedStopReport) == nil && activates(submission))
        Darwin.close(reader)
        let invalidStop: [(String, Any?)] = [("stopSourceGeneration", source + 1), ("runtimeStopped", false),
            ("lastError", "watchdog won"), ("uncertainSettingsGeneration", source),
            ("cleanupStages", nil), ("stopOriginalDirectoryScope", nil)]
        for (key, value) in invalidStop {
            var rejected = failedStopReport
            rejected[key] = value
            assert(proof(rejected) == nil, key)
        }
        var pendingSettings = failedStopReport
        pendingSettings["cleanupStages"] = ["coreClose": "failed",
            "nativeReset": ["settingsCallbackPending": true, "tunCustodyUncertain": true]]
        var blocker: String?
        let blockedBySettings = VpnFailedStopRecovery(report: pendingSettings, reportDigest: failedStopDigest,
                                                     directory: directory, withheld: { blocker = $0 })
        assert(blockedBySettings == nil && blocker == "settings-unconfirmed")

        var sealedAuth = parentRun, sealedDirectory = parentRun, originalDirectory = parentRun
        let statePath = "/group/shared-ts"
        sealedAuth["nodes"] = [["tag": "ts", "stateDirectory": statePath, "stateFile": statePath + "/tailscaled.state",
                                "writerState": "SealedDrained", "stateFileState": "Missing", "stateFileRevision": "",
                                "profileState": "None", "profileFingerprint": ""]]
        let directoryNode: [String: Any] = ["tag": "ts", "stateDirectory": statePath, "directoryIdentity": "unix:1:2:3:4",
            "incarnation": String(repeating: "1", count: 32), "directoryEpoch": String(repeating: "2", count: 32),
            "writerState": "SealedDrained", "censusVersion": 1, "failure": ""]
        sealedDirectory["nodes"] = [directoryNode]
        originalDirectory["nodes"] = [directoryNode]
        sealedDirectory["terminal"] = "SealedDrained"; sealedAuth["terminal"] = "SealedDrained"
        sealedDirectory["censusComplete"] = true; sealedAuth["censusComplete"] = true; originalDirectory["censusComplete"] = true
        var withStore = failedStopReport
        withStore["tailscaleStoreScope"] = try export(authContract, sealedAuth)
        withStore["tailscaleDirectoryScope"] = try export(directoryContract, sealedDirectory)
        withStore["stopOriginalDirectoryScope"] = try export(directoryContract, originalDirectory)
        guard let sealedRecovery = proof(withStore) else { throw POSIXError(.EIO) }
        assert(sealedRecovery.startEvidence(projected)["failedStopEmptyRuns"] == nil)
        withStore["stopOriginalDirectoryScope"] = report["tailscaleDirectoryScope"]
        assert(proof(withStore) == nil)
        withStore["stopOriginalDirectoryScope"] = try export(directoryContract, originalDirectory)
        sealedDirectory["terminal"] = "Unknown"
        withStore["tailscaleDirectoryScope"] = try export(directoryContract, sealedDirectory)
        assert(proof(withStore) == nil)

        try FileManager.default.removeItem(at: stopIntent)
        let contradictions: [(String, Any?)] = [
            ("tailscaleStoreScope", nil),
            ("tailscaleStoreScope", "{\"instances\":[]}"),
            ("tailscaleStoreScope", recorded["tailscaleStoreScope"]),
            ("tailscaleDirectoryScope", recorded["tailscaleDirectoryScope"]),
            ("managedColdStoreCohort", "unknown"),
            ("uncertainSettingsGeneration", 1),
            ("cleanupError", "reset failed"),
            ("stopSourceGeneration", 1),
            ("operationRequestID", "another-request"),
            ("generation", 2),
        ]
        for (key, value) in contradictions {
            var rejected = failed; rejected[key] = value
            assert(!vpnWitnessedProviderExit(identity: identity, report: rejected, directory: directory), key)
        }
        var changed = recorded
        changed["stopOriginalDirectoryScope"] = "unsettled"
        assert(!vpnWitnessedProviderExit(identity: identity, report: changed, directory: directory))
        changed = recorded
        func setCohort(_ children: [[String: Any]]) throws {
            changed["managedColdStoreCohort"] = String(decoding: try JSONSerialization.data(withJSONObject: [
                "contractVersion": "polaris-ts-startup-cohort-v1", "censusComplete": true,
                "parent": parentRun, "initialChildren": children
            ]), as: UTF8.self)
        }
        try setCohort([])
        assert(vpnWitnessedProviderExit(identity: identity, report: changed, directory: directory))
        var legacy = changed
        legacy.removeValue(forKey: "providerWitness")
        let reportDigest = String(repeating: "a", count: 64)
        let changedDigest = String(repeating: "b", count: 64)
        var otherProfile = identity
        otherProfile["sessionID"] = "different-profile"
        guard let binding = VpnLegacyRecoveryBinding(profile: identity, predecessor: identity, report: legacy, digest: reportDigest),
              let otherBinding = VpnLegacyRecoveryBinding(profile: otherProfile, predecessor: identity,
                                                           report: legacy, digest: reportDigest),
              let otherReport = VpnLegacyRecoveryBinding(profile: identity, predecessor: identity,
                                                          report: legacy, digest: changedDigest) else {
            throw POSIXError(.EIO)
        }
        let proof = VpnLegacyRecoveryProof(binding: binding, armedTick: 10)
        assert(proof.permits(binding, tick: 9))
        assert(!proof.permits(binding, tick: 0))
        assert(!proof.permits(binding, tick: 10))
        assert(!proof.permits(binding, tick: 11))
        assert(!proof.permits(otherBinding, tick: 9))
        assert(!proof.permits(otherReport, tick: 9))
        let firstB = VpnLegacyRecoveryProof.Report(run: otherBinding.profile, digest: changedDigest)
        let originalA = VpnLegacyRecoveryProof.Report(run: binding.run, digest: binding.reportDigest)
        var retainedB = proof
        retainedB.claim = .init(firstReport: firstB, predecessorReport: originalA)
        assert(retainedB.permits(binding, tick: 11))
        assert(!retainedB.permits(otherBinding, tick: 11))
        assert(retainedB.matches(firstB, original: nil))
        assert(retainedB.matches(originalA, original: nil))
        assert(!retainedB.matches(.init(run: firstB.run, digest: reportDigest), original: nil))
        assert(!retainedB.matchesIntent(current: nil, previousClaim: nil))
        assert(!retainedB.matchesIntent(current: binding.run, previousClaim: nil))
        assert(retainedB.matchesIntent(current: firstB.run, previousClaim: nil))
        // C changed the intent and died before claiming it. The stored B
        // claim still protects both first-report states on the next retry.
        assert(retainedB.matchesIntent(current: binding.run, previousClaim: firstB.run))
        assert(!proof.matchesIntent(current: binding.run, previousClaim: firstB.run))
        assert(VpnLegacyRecoveryBinding(profile: identity, predecessor: identity, report: changed, digest: reportDigest) == nil)
        assert(VpnLegacyRecoveryBinding(profile: identity, predecessor: identity, report: report, digest: reportDigest) == nil)
        try setCohort([parentRun])
        assert(!vpnWitnessedProviderExit(identity: identity, report: changed, directory: directory))
        changed.removeValue(forKey: "providerWitness")
        assert(VpnLegacyRecoveryBinding(profile: identity, predecessor: identity, report: changed, digest: reportDigest) == nil)
        let successor = TunnelLifecycle()
        let next = TunnelIdentity(sessionID: "session-b", requestID: "start-b", configDigest: "digest-b")
        let blocked = directory.appendingPathComponent("report-is-directory", isDirectory: true)
        try FileManager.default.createDirectory(at: blocked, withIntermediateDirectories: false)
        func refuseReader() throws -> TunnelProviderWitness? { throw POSIXError(.EBUSY) }
        do {
            _ = try successor.start(next, witness: try refuseReader())
            assertionFailure("A recovery Start proceeded after reader acquisition failed")
        } catch {}
        do {
            _ = try successor.start(next, witness: witness, publish: { try $0.write(to: blocked) })
            assertionFailure("A recovery Start proceeded after its first report failed to write")
        } catch {}
        assert(successor.report().generation == 0 && successor.report().identity == nil)
        assert(!successor.prepareStop(identity: next, requestID: "stop-b"))
        assert(successor.observeSession(identity: next, nonce: "observe-b") == nil)

        _ = try successor.start(next, witness: witness)
        do {
            try successor.report().write(to: blocked)
            assertionFailure("An unavailable report destination unexpectedly wrote")
        } catch {}
        assert(successor.report().providerWitness == witness)

        let reportURL = directory.appendingPathComponent("tunnel-lifecycle.json")
        try successor.report().write(to: reportURL)
        let published = try JSONSerialization.jsonObject(with: Data(contentsOf: reportURL)) as? [String: Any]
        let recordedWitness = published?["providerWitness"] as? [String: UInt64]
        assert(recordedWitness == ["device": witness.device, "inode": witness.inode])
        let recovered = TunnelLifecycle()
        let recoveredGeneration = try recovered.start(next, witness: witness, publish: { try $0.write(to: reportURL) })
        let recoveryReport = try JSONSerialization.jsonObject(with: Data(contentsOf: reportURL)) as? [String: Any]
        assert(recoveryReport?["lifecycle"] as? String == "starting")
        assert(recoveryReport?["generation"] as? UInt64 == recoveredGeneration)
        assert(recovered.observeSession(identity: next, nonce: "after-durable-claim") != nil)
        assert(TunnelProviderWitness.at(path) == witness)

        func acquireDuplicateWitness() -> TunnelProviderWitness? {
            assertionFailure("A rejected Start tried to open a reader")
            return nil
        }
        do {
            _ = try successor.start(next, witness: acquireDuplicateWitness())
            assertionFailure("A live lifecycle accepted a duplicate Start")
        } catch {}
        assert(successor.report().providerWitness == witness)

        try FileManager.default.moveItem(atPath: path, toPath: path + ".old")
        guard mkfifo(path, 0o600) == 0 else { throw POSIXError(.EIO) }
        assert(!vpnWitnessedProviderExit(identity: identity, report: recorded, directory: directory))
        assert(!witness.hasNoReaders(at: path))
    }

    private static func trafficHistoryCases() throws {
        var history = TunnelTrafficWindow()
        for i: UInt64 in 1...75 {
            history.record(at: i * 1_000, observedAt: i * 1_001, upload: i * 40, download: i * 100, connections: 2)
        }
        let page = history.snapshot(now: 75_000, after: nil)
        assert(page.samples.count == 62 && page.samples.first?.monotonicMs == 14_000)
        assert(page.samples.dropFirst().first?.monotonicMs == 15_000)
        assert(page.samples.last?.observedAtMs == 75_075)
        let cursor = TunnelTrafficWindow.Cursor(sourceEpoch: page.sourceEpoch, sequence: 75)
        // A measured zero-throughput interval preserves the two real totals.
        history.record(at: 76_000, observedAt: 76_080, upload: 3_000, download: 7_500, connections: 2)
        let live = history.snapshot(now: 76_000, after: cursor)
        assert(live.samples.count == 1 && live.samples.first?.reprime == false)
        assert(live.samples.first?.totalUpload == page.samples.last?.totalUpload)
        history.markGap()
        history.record(at: 76_250, observedAt: 76_300, upload: 3_010, download: 7_510, connections: 2)
        history.record(at: 77_000, observedAt: 77_080, upload: 3_020, download: 7_520, connections: 2)
        let gap = history.snapshot(now: 77_000, after: cursor)
        assert(gap.samples.map(\.monotonicMs) == [76_000, 77_000])
        assert(gap.samples.last?.reprime == true)
        assert(history.snapshot(now: 137_001, after: nil).samples.isEmpty)
        history.record(at: 138_000, observedAt: 138_080, upload: 3_040, download: 7_550, connections: 1)
        let resume = history.snapshot(now: 138_000, after: cursor)
        assert(resume.samples.map(\.sequence) == [77, 78])
        assert(resume.samples.last?.reprime == true)
        history.record(at: 139_000, observedAt: 139_080, upload: 10, download: 30, connections: 1)
        let reset = history.snapshot(now: 139_000, after: cursor)
        assert(reset.sourceEpoch != page.sourceEpoch && reset.samples.map(\.sequence) == [1])
        assert(reset.samples.first?.reprime == true)

        let identity = TunnelIdentity(sessionID: "traffic-session", requestID: "start", configDigest: "digest")
        let lifecycle = TunnelLifecycle()
        let start = try lifecycle.start(identity)
        assert(!lifecycle.admitsTraffic(identity: identity, generation: start))
        try admitRuntimeFixture(lifecycle, generation: start)
        assert(lifecycle.complete(start, phase: "running", stopped: false))
        assert(lifecycle.admitsTraffic(identity: identity, generation: start))
        let reload = try lifecycle.reload()
        assert(!lifecycle.admitsTraffic(identity: identity, generation: start))
        try admitRuntimeFixture(lifecycle, generation: reload)
        assert(lifecycle.complete(reload, phase: "running", stopped: false))
        assert(lifecycle.admitsTraffic(identity: identity, generation: reload))
        _ = lifecycle.stop()
        assert(!lifecycle.admitsTraffic(identity: identity, generation: reload))
    }

    static func main() throws {
        try trafficHistoryCases()
        try profileReuseCases()
        let exitDigest = String(repeating: "d", count: 64)
        let exitIdentity: [String: Any] = ["sessionID": "exit-session", "requestID": "original-start", "configDigest": exitDigest]
        var exitRun: [String: Any] = ["runNonce": String(repeating: "1", count: 64), "configDigest": exitDigest,
                                      "terminal": "Unknown", "censusComplete": true, "nodes": [[String: Any]]()]
        func exitExport(_ contract: String, _ run: [String: Any]) throws -> String {
            String(decoding: try JSONSerialization.data(withJSONObject: [
                "contractVersion": contract, "globalCleanupEvidence": "CleanupUnknown", "instances": [run]
            ]), as: UTF8.self)
        }
        let emptyDirectoryExport = try exitExport("polaris-ts-directory-retirement-v1", exitRun)
        exitRun["censusComplete"] = false // A live auth inventory is not a terminal writer receipt.
        let emptyAuthExport = try exitExport("polaris-ts-auth-writer-retirement-v1", exitRun)
        var exited: [String: Any] = ["identity": exitIdentity, "lifecycle": "running", "runtimeStopped": false,
                                    "generation": 1, "operationRequestID": "original-start",
                                    "tailscaleStoreScope": emptyAuthExport, "tailscaleDirectoryScope": emptyDirectoryExport]
        assert(vpnMayReuseProfileAfterProviderExit(identity: exitIdentity, report: exited))
        try providerWitnessCases(identity: exitIdentity, report: exited, parentRun: exitRun)
        assert(!vpnIdempotentStopIsConfirmed(evidence: exited, expectedGeneration: nil))
        exited["runtimeStopped"] = 0
        assert(!vpnMayReuseProfileAfterProviderExit(identity: exitIdentity, report: exited))
        exited["runtimeStopped"] = false
        exited["operationRequestID"] = "reload"
        assert(!vpnMayReuseProfileAfterProviderExit(identity: exitIdentity, report: exited))
        exited["operationRequestID"] = "original-start"
        exited["uncertainSettingsGeneration"] = 1
        assert(!vpnMayReuseProfileAfterProviderExit(identity: exitIdentity, report: exited))
        exited.removeValue(forKey: "uncertainSettingsGeneration")
        exited.removeValue(forKey: "tailscaleDirectoryScope")
        assert(!vpnMayReuseProfileAfterProviderExit(identity: exitIdentity, report: exited))
        let executable = URL(fileURLWithPath: "/app/PlugIns/PacketTunnel.appex/PacketTunnel")
        assert(tlsCapabilityImageMatches(executable.path, executable: executable))
        assert(!tlsCapabilityImageMatches("/other/PacketTunnel", executable: executable))
        assert(!tlsCapabilityImageMatches("/app/Frameworks/Other.framework/Other", executable: executable))

        tailnetRouteSourceAuthorityCases()
        reloadStoreCohortCases()
        try nativeTunTransactionCases()
        try suspendedNativeTunLeaseCases()
        try directoryRetirementCases()
        try reloadCustodyCases()
        managedBootstrapCases()
        try runtimeProtocolAdmissionCases()
        try preflightRebindCases()
        try ordinaryStopDispatchCases()
        let identity = TunnelIdentity(sessionID: "session-a", requestID: "start-a", configDigest: "digest-a")
        let lifecycle = TunnelLifecycle()
        let start = try lifecycle.start(identity)
        try admitRuntimeFixture(lifecycle, generation: start)
        assert(lifecycle.complete(start, phase: "running", stopped: false))
        let reload1 = try lifecycle.reload()
        try admitRuntimeFixture(lifecycle, generation: reload1)
        assert(lifecycle.complete(reload1, phase: "running", stopped: false))
        let reload2 = try lifecycle.reload()
        assert(reload1 != reload2)
        assert(!lifecycle.timeout(reload1, "old reload watchdog"))
        assert(lifecycle.report().lifecycle == "reloadAccepted")
        try admitRuntimeFixture(lifecycle, generation: reload2)
        assert(lifecycle.complete(reload2, phase: "running", stopped: false))
        // This watchdog started at the same generation as the reload. Success
        // won before it acquired the lifecycle lock, so phase must also be checked.
        assert(!lifecycle.timeout(reload2, "same-token watchdog after success", expectedPhase: "reloadAccepted"))
        assert(lifecycle.report().lifecycle == "running")

        let lateSettings = TunnelSettingsCompletion()
        do { try lateSettings.wait(seconds: 0); assertionFailure("Expected settings timeout") } catch {}
        assert(lateSettings.callbackPending && lateSettings.timedOut)
        assert(lateSettings.finish(nil)) // Actual callback ownership survives waiter timeout.
        assert(!lateSettings.callbackPending)
        assert(!lateSettings.finish(nil))
        assert(lifecycle.timeout(reload2, "settings timeout: system callback may still apply"))
        assert(!lifecycle.accepts(reload2))
        let stop = lifecycle.stop()!
        assert(!lifecycle.complete(start, phase: "running", stopped: false))
        assert(lifecycle.complete(stop, phase: "stopped", stopped: true))
        assert(lifecycle.report().runtimeStopped == true)
        assert(lifecycle.report().cleanupEvidence == "CleanupUnknown")
        assert(lifecycle.report().lifecycle == "uncertain")
        do { _ = try lifecycle.start(identity); assertionFailure("New core admitted after settings timeout") } catch {}

        // The OS settings request was submitted by start before stop superseded
        // it. It times out before stop's own deadline, then the Go stop returns.
        // Discarding this old token's timeout would admit a new core while the
        // original OS request can still apply settings to that new session.
        let supersededSettings = TunnelLifecycle()
        let submittingStart = try supersededSettings.start(identity)
        let pendingSystemCallback = TunnelSettingsCompletion()
        let supersedingStop = supersededSettings.stop()!
        assert(!supersededSettings.accepts(submittingStart))
        do {
            try pendingSystemCallback.wait(seconds: 0)
            assertionFailure("Expected old submitted settings request to time out")
        } catch {
            supersededSettings.settingsUncertain(submittingStart, error.localizedDescription)
        }
        assert(supersededSettings.complete(supersedingStop, phase: "stopped", stopped: true))
        assert(supersededSettings.report().runtimeStopped == true)
        assert(supersededSettings.report().uncertainSettingsGeneration == submittingStart)
        assert(supersededSettings.report().lifecycle == "uncertain")
        assert(pendingSystemCallback.callbackPending)
        assert(pendingSystemCallback.finish(nil))
        assert(!pendingSystemCallback.callbackPending)
        assert(supersededSettings.report().lifecycle == "uncertain")
        do { _ = try supersededSettings.start(identity); assertionFailure("New core admitted while old OS settings may still apply") } catch {}

        let localReset = TunnelNativeReset(settingsCallbackPending: false, tunCustodyUncertain: false)
        let returned = TunnelCleanupStages(coreClose: .returned, nativeReset: localReset)
        let lateStop = TunnelLifecycle()
        _ = try lateStop.start(identity)
        assert(lateStop.prepareStop(identity: identity, requestID: "stop-late"))
        let overdue = lateStop.stop()!
        assert(lateStop.timeout(overdue, "stop watchdog expired"))
        assert(lateStop.complete(overdue, phase: "stopped", stopped: true, cleanup: returned))
        assert(lateStop.report().cleanupStages == nil)
        assert(lateStop.report().lastError == "stop watchdog expired")

        let racingStop = TunnelLifecycle()
        let racingStart = try racingStop.start(identity)
        var timedOutReport: TunnelReport?
        var stopObservations: [TunnelObservation] = []
        assert(racingStop.prepareStop(identity: identity, requestID: "stop-racing", nonce: "original-stop") {
            guard let received = $0 else { assertionFailure("Missing timeout observation"); return }
            assert(timedOutReport?.generation == received.report.generation)
            assert(received.report.uncertainSettingsGeneration == racingStart)
            assert(racingStop.report().lifecycle == "uncertain")
            stopObservations.append(received)
        })
        let racingToken = racingStop.stop()!
        let completion = TunnelCompletion<Void> { _ in assert(stopObservations.count == 1) }
        assert(completion.finish((), before: {
            racingStop.timeoutStop(racingToken, "stop watchdog expired") { expected in
                assert(expected.uncertainSettingsGeneration == nil)
                racingStop.settingsUncertain(racingStart, "the original settings callback has not joined")
                timedOutReport = racingStop.report(matching: expected)
                return timedOutReport
            }
        }))
        assert(stopObservations.first?.observationNonce == "original-stop")
        assert(stopObservations.first?.report.operationRequestID == "stop-racing")
        assert(racingStop.stop() == nil)
        racingStop.finishStop(racingToken, cleanup: returned, completion: completion) { lateReport in
            assert(lateReport.generation == timedOutReport?.generation)
            assert(lateReport.runtimeStopped == nil && lateReport.cleanupStages == nil)
            return lateReport
        }
        assert(stopObservations.count == 1 && racingStop.report().lifecycle == "uncertain")
        assert(racingStop.stop() == racingToken + 1)
        assert(racingStop.report(matching: timedOutReport!) == nil)

        let heldCloseFailure = TunnelLifecycle()
        let failed = try heldCloseFailure.start(identity)
        assert(heldCloseFailure.prepareStop(identity: identity, requestID: "stop-failed"))
        let failedStop = heldCloseFailure.stop()!
        heldCloseFailure.retainCleanupFailure(coreClose: "Core close failed: endpoint")
        let failedClose = TunnelCleanupStages(coreClose: .failed, nativeReset: localReset)
        assert(!heldCloseFailure.complete(failed, phase: "failed", stopped: true, cleanup: returned))
        assert(heldCloseFailure.report().cleanupStages == nil)
        assert(heldCloseFailure.complete(failedStop, phase: "stopped", stopped: true, cleanup: failedClose))
        assert(!heldCloseFailure.complete(failed, phase: "running", stopped: false))
        let stopReport = heldCloseFailure.report()
        assert(stopReport.operationRequestID == "stop-failed" && stopReport.stopSourceGeneration == failed)
        assert(stopReport.generation == failedStop && stopReport.cleanupStages?.coreClose == .failed)
        assert(stopReport.cleanupStages?.nativeReset.settingsCallbackPending == false)
        assert(stopReport.cleanupStages?.nativeReset.tunCustodyUncertain == false)
        assert(stopReport.cleanupError == "Core close failed: endpoint")
        assert(heldCloseFailure.report().cleanupEvidence == "CleanupUnknown")
        assert(heldCloseFailure.prepareStop(identity: identity, requestID: "stop-retry"))
        assert(heldCloseFailure.report().operationRequestID == "stop-retry")
        assert(heldCloseFailure.report().cleanupStages == nil)
        assert(!heldCloseFailure.complete(failedStop, phase: "stopped", stopped: true, cleanup: failedClose))
        assert(heldCloseFailure.report().cleanupStages == nil)
        let repeatStop = heldCloseFailure.stop()!
        assert(heldCloseFailure.report().cleanupStages == nil)
        let nativeResetDebt = TunnelNativeReset(settingsCallbackPending: true, tunCustodyUncertain: true)
        heldCloseFailure.retainCleanupFailure(nativeReset: nativeResetDebt.failure)
        assert(heldCloseFailure.complete(repeatStop, phase: "stopped", stopped: true,
            cleanup: TunnelCleanupStages(coreClose: .notHeld, nativeReset: nativeResetDebt)))
        assert(heldCloseFailure.report().cleanupStages?.coreClose == .notHeld)
        assert(heldCloseFailure.report().cleanupStages?.nativeReset.settingsCallbackPending == true)
        assert(heldCloseFailure.report().cleanupStages?.nativeReset.tunCustodyUncertain == true)
        assert(heldCloseFailure.report().cleanupError == "Core close failed: endpoint; Native reset incomplete: the original NE settings callback has not joined; native TUN settings or descriptor custody remains uncertain")
        let unpreparedStop = heldCloseFailure.stop()!
        assert(heldCloseFailure.complete(unpreparedStop, phase: "stopped", stopped: true, cleanup: returned))
        assert(heldCloseFailure.report().cleanupStages == nil)
        do { _ = try heldCloseFailure.start(identity); assertionFailure("New core admitted after close failure") } catch {}

        var calls = 0
        let callsLock = NSLock()
        let once = TunnelCompletion<Int> { _ in callsLock.lock(); calls += 1; callsLock.unlock() }
        DispatchQueue.concurrentPerform(iterations: 100) { once.finish($0) }
        assert(calls == 1)

        let profile: [String: Any] = ["sessionID": "session-a", "requestID": "start-a", "configDigest": "digest-a"]
        var report: [String: Any] = ["identity": profile, "operationRequestID": "old-stop", "runtimeStopped": true,
                                   "lifecycle": "stopped", "cleanupEvidence": "Exact", "cleanupError": "close failed"]
        // A cold host may address its profile but cannot classify it as an orphan.
        let cold = vpnSessionEvidence(profileIdentity: profile, report: nil)
        assert(cold["ownership"] as? String == "profileMatchedUnattested")
        assert(cold["runtimeStopped"] == nil)
        assert(vpnIdleFailure(evidence: cold, profileExists: true, active: false) != nil)
        assert(vpnIdleFailure(evidence: [:], profileExists: false, active: false) == nil)
        let legacy = vpnSessionEvidence(profileIdentity: nil, report: nil)
        assert(vpnIdleFailure(evidence: legacy, profileExists: true, active: false) != nil)
        let oldStop = vpnSessionEvidence(profileIdentity: profile, report: report, stopRequestID: "new-stop")
        assert(oldStop["runtimeStopped"] == nil)
        assert(oldStop["cleanupError"] as? String == "close failed")
        assert(oldStop["cleanupEvidence"] as? String == "CleanupUnknown")
        assert(vpnStopFailure(evidence: oldStop, profileExists: true) != nil)
        report["operationRequestID"] = "new-stop"
        let currentStop = vpnSessionEvidence(profileIdentity: profile, report: report, stopRequestID: "new-stop")
        assert(currentStop["runtimeStopped"] as? Bool == true)
        assert(currentStop["cleanupEvidence"] as? String == "CleanupUnknown")
        assert(vpnStopFailure(evidence: currentStop, profileExists: true) != nil) // matching Close failure still fails
        report["cleanupError"] = nil
        let successfulStop = vpnSessionEvidence(profileIdentity: profile, report: report, stopRequestID: "new-stop")
        assert(vpnStopFailure(evidence: successfulStop, profileExists: true) == nil)
        assert(vpnIdleFailure(evidence: successfulStop, profileExists: true, active: false) == nil)
        var unsettledSettings = successfulStop
        unsettledSettings["uncertainSettingsGeneration"] = 7
        assert(vpnIdleFailure(evidence: unsettledSettings, profileExists: true, active: false)?.contains("NE settings") == true)
        unsettledSettings["cleanupError"] = 1
        assert(vpnIdleFailure(evidence: unsettledSettings, profileExists: true, active: false)?.contains("unreadable") == true)
        for (key, invalid) in ["lastError": 7, "runtimeStopped": 1, "generation": "8"] as [String: Any] {
            var malformedReport = report
            malformedReport[key] = invalid
            let malformed = vpnSessionEvidence(profileIdentity: profile, report: malformedReport, stopRequestID: "new-stop")
            assert(malformed["lastError"] as? String == "The VPN lifecycle report is unreadable; cleanup is unknown")
            assert(vpnIdleFailure(evidence: malformed, profileExists: true, active: false) != nil)
        }
        var disconnectedStop = successfulStop
        disconnectedStop["active"] = false; disconnectedStop["running"] = false; disconnectedStop["status"] = 1
        disconnectedStop["extensionGeneration"] = NSNumber(value: 8)
        assert(vpnIdempotentStopIsConfirmed(evidence: disconnectedStop, expectedGeneration: 7))
        assert(!vpnIdempotentStopIsConfirmed(evidence: disconnectedStop, expectedGeneration: 8))
        assert(disconnectedStop["tailscaleStoreRetirement"] == nil)
        var staleDisconnectedStop = disconnectedStop
        staleDisconnectedStop["runtimeStopped"] = nil
        assert(!vpnIdempotentStopIsConfirmed(evidence: staleDisconnectedStop, expectedGeneration: 7))
        staleDisconnectedStop = disconnectedStop; staleDisconnectedStop["lastError"] = "unknown cleanup"
        assert(!vpnIdempotentStopIsConfirmed(evidence: staleDisconnectedStop, expectedGeneration: 7))
        // Actual recovery helper used by the disconnected no-op Stop branch.
        // A host deadline/read failure must yield to a late clean native report.
        var hostSession: String? = "session-a"
        var hostReason: String? = "Host Stop deadline expired"
        let oldOperation = report["operationRequestID"] as? String
        assert(vpnRecoverRepeatedStop(evidence: disconnectedStop, expectedGeneration: 7,
            uncertainSession: &hostSession, uncertainReason: &hostReason))
        assert(hostSession == nil && hostReason == nil)
        assert(vpnIdleFailure(evidence: disconnectedStop, profileExists: true, active: false) == nil)
        assert(report["operationRequestID"] as? String == oldOperation)
        assert(disconnectedStop["tailscaleStoreRetirement"] == nil)
        for key in ["cleanupError", "lastError", "uncertainSettingsGeneration"] {
            var bad = disconnectedStop
            if key == "uncertainSettingsGeneration" { bad[key] = NSNumber(value: 9) }
            else { bad[key] = "provider quarantine" }
            hostSession = "session-a"; hostReason = "host observation unknown"
            assert(!vpnRecoverRepeatedStop(evidence: bad, expectedGeneration: 7,
                uncertainSession: &hostSession, uncertainReason: &hostReason))
            assert(hostSession == "session-a" && hostReason == "host observation unknown")
        }
        hostSession = "different-session"; hostReason = "other owner still unknown"
        assert(!vpnRecoverRepeatedStop(evidence: disconnectedStop, expectedGeneration: 7,
            uncertainSession: &hostSession, uncertainReason: &hostReason))
        assert(hostSession == "different-session" && hostReason == "other owner still unknown")
        // Execute the failure transition used by VpnPlugin.stop's actual catch,
        // then retry A. A rejected Stop must not rebind uncertainty B to A.
        hostSession = "session-b"; hostReason = "late B callback remains unknown"
        for _ in 0..<2 {
            do {
                guard vpnRecoverRepeatedStop(evidence: disconnectedStop, expectedGeneration: 7,
                    uncertainSession: &hostSession, uncertainReason: &hostReason) else {
                    throw NSError(domain: "PolarisVPN", code: 1,
                        userInfo: [NSLocalizedDescriptionKey: "CleanupUnknown: The disconnected session has no matching completed Stop"])
                }
                assertionFailure("A cannot clear B's host uncertainty")
            } catch {
                vpnRecordStopFailure(sessionID: "session-a", reason: error.localizedDescription,
                    uncertainSession: &hostSession, uncertainReason: &hostReason)
            }
            assert(hostSession == "session-b" && hostReason == "late B callback remains unknown")
        }
        // A failure for its own scope can still be recorded and then recovered.
        hostSession = nil; hostReason = nil
        vpnRecordStopFailure(sessionID: "session-a", reason: "same-session host timeout",
            uncertainSession: &hostSession, uncertainReason: &hostReason)
        assert(vpnRecoverRepeatedStop(evidence: disconnectedStop, expectedGeneration: 7,
            uncertainSession: &hostSession, uncertainReason: &hostReason))
        assert(hostSession == nil && hostReason == nil)
        hostSession = nil; hostReason = "unscoped host failure"
        vpnRecordStopFailure(sessionID: "session-a", reason: "narrower failure",
            uncertainSession: &hostSession, uncertainReason: &hostReason)
        assert(hostSession == nil && hostReason == "unscoped host failure")
        var wrongProfile: [String: Any] = ["status":1, "running":false, "active":false]
        wrongProfile.merge(vpnSessionEvidence(profileIdentity: ["sessionID":"different", "requestID":"start-a", "configDigest":"digest-a"],
            report: report, stopRequestID: oldOperation)) { _, live in live }
        hostSession = "session-a"; hostReason = "host unknown"
        assert(!vpnRecoverRepeatedStop(evidence: wrongProfile, expectedGeneration: 7,
            uncertainSession: &hostSession, uncertainReason: &hostReason))
        assert(hostReason == "host unknown")
        // A later Status or Start can settle only a recorded host Stop with its exact durable terminal.
        let timedOutStop = VpnUnconfirmedStop(identity: profile, requestID: "new-stop", sourceGeneration: 7)
        var lateTerminal = report
        lateTerminal["generation"] = NSNumber(value: 8)
        lateTerminal["stopSourceGeneration"] = NSNumber(value: 7)
        func stopSettled(_ report: [String: Any]?, manager: [String: Any] = profile,
                         durableStop: String? = "new-stop", active: Bool = false,
                         stop: VpnUnconfirmedStop = timedOutStop) -> Bool {
            var evidence = vpnSessionEvidence(profileIdentity: manager, report: report, stopRequestID: durableStop)
            evidence["active"] = active
            evidence["running"] = active
            evidence["status"] = active ? 3 : 1
            return stop.isSettled(evidence: evidence, managerIdentity: manager,
                                  stopIntent: durableStop, report: report)
        }
        assert(!stopSettled(nil))
        // A failed Stop B used only to read back A has no submitted intent.
        assert(!timedOutStop.canBeReplaced(by: nil))
        assert(stopSettled(lateTerminal))
        assert(!stopSettled(lateTerminal, active: true))
        assert(!stopSettled(lateTerminal, durableStop: nil))
        assert(!stopSettled(lateTerminal, durableStop: "different-stop"))
        var otherRun = profile
        otherRun["requestID"] = "later-start"
        assert(!stopSettled(lateTerminal, manager: otherRun))
        var failedCleanup = lateTerminal
        failedCleanup["lifecycle"] = "uncertain"
        failedCleanup["cleanupError"] = "Core close failed; native TUN custody remains uncertain"
        failedCleanup["cleanupStages"] = ["coreClose": "failed",
            "nativeReset": ["settingsCallbackPending": false, "tunCustodyUncertain": true]]
        func reportsStopFailure(_ report: [String: Any], run: [String: Any] = profile,
                                request: String? = "new-stop") -> Bool {
            vpnSessionEvidence(profileIdentity: run, report: report, stopRequestID: request)["stopCleanupFailed"] as? Bool == true
        }
        assert(reportsStopFailure(failedCleanup))
        assert(!stopSettled(failedCleanup))
        assert(!reportsStopFailure(lateTerminal))
        assert(!reportsStopFailure(failedCleanup, request: nil))
        assert(!reportsStopFailure(failedCleanup, request: "different-stop"))
        assert(!reportsStopFailure(failedCleanup, run: otherRun))
        for (key, value) in [("cleanupStages", nil), ("cleanupError", nil),
                             ("stopSourceGeneration", 6), ("runtimeStopped", false), ("lifecycle", "stopping")] as [(String, Any?)] {
            var unsuitable = failedCleanup
            unsuitable[key] = value
            assert(!reportsStopFailure(unsuitable), key)
        }
        let unrelatedStop = VpnUnconfirmedStop(identity: otherRun, requestID: "next-stop", sourceGeneration: 7)
        assert(!timedOutStop.canBeReplaced(by: unrelatedStop))
        // Once B commits its own intent, the same session still needs B's own terminal.
        let submittedRetry = VpnUnconfirmedStop(identity: profile, requestID: "next-stop", sourceGeneration: 7)
        assert(timedOutStop.canBeReplaced(by: submittedRetry))
        assert(!stopSettled(lateTerminal, durableStop: "next-stop"))
        assert(!stopSettled(lateTerminal, durableStop: "next-stop", stop: submittedRetry))
        var retryTerminal = lateTerminal
        retryTerminal["operationRequestID"] = "next-stop"
        assert(stopSettled(retryTerminal, durableStop: "next-stop", stop: submittedRetry))
        assert(!stopSettled(retryTerminal, durableStop: "next-stop"))
        for (key, value) in ["operationRequestID": "old-stop", "generation": NSNumber(value: 9),
                             "stopSourceGeneration": NSNumber(value: 8), "cleanupError": "Core or TUN cleanup failed",
                             "lastError": "provider reported error", "uncertainSettingsGeneration": NSNumber(value: 8),
                             "runtimeStopped": false] as [String: Any] {
            var unsuitable = lateTerminal
            unsuitable[key] = value
            assert(!stopSettled(unsuitable))
        }
        var observedAfterTimeout = vpnSessionEvidence(profileIdentity: profile, report: lateTerminal, stopRequestID: "new-stop")
        assert(observedAfterTimeout["tailscaleStoreRetirement"] == nil)
        observedAfterTimeout["lastError"] = "Host Stop deadline expired"
        assert(vpnIdleFailure(evidence: observedAfterTimeout, profileExists: true, active: false) != nil)
        assert(vpnIdleFailure(evidence: vpnSessionEvidence(profileIdentity: profile, report: lateTerminal, stopRequestID: "new-stop"),
                              profileExists: true, active: false) == nil)
        var incompleteStop = successfulStop
        incompleteStop["runtimeStopped"] = false
        assert(vpnStopFailure(evidence: incompleteStop, profileExists: true) != nil)
        incompleteStop["runtimeStopped"] = nil
        assert(vpnStopFailure(evidence: incompleteStop, profileExists: true) != nil)
        assert(vpnStopFailure(evidence: [:], profileExists: false) == nil)
        // Both host processes begin at generation 1. Their NE stop request IDs
        // must differ, and the old report must not acknowledge the new request.
        let oldHostRequest = freshVpnRequestID("1")
        let newHostRequest = freshVpnRequestID("1")
        assert(oldHostRequest != newHostRequest)
        report["operationRequestID"] = oldHostRequest
        let newHostStop = vpnSessionEvidence(profileIdentity: profile, report: report, stopRequestID: newHostRequest)
        assert(newHostStop["runtimeStopped"] == nil)
        assert(vpnStopFailure(evidence: newHostStop, profileExists: true) != nil)
        assert(vpnIdleFailure(evidence: newHostStop, profileExists: true, active: false) != nil)

        // A timeout cannot undo the OS preference write. Admission stays blocked
        // until that specific callback returns, then late callbacks cannot clear
        // a newer write or publish a new operation's success.
        let mutation = VpnPreferenceMutation()
        assert(mutation.begin(oldHostRequest))
        assert(mutation.pending)
        assert(!mutation.begin(newHostRequest))
        assert(!mutation.finish(newHostRequest))
        assert(mutation.pending)
        assert(mutation.finish(oldHostRequest))
        assert(!mutation.pending)
        assert(mutation.begin(newHostRequest))
        assert(!mutation.finish(oldHostRequest))
        assert(mutation.requestID == newHostRequest)

        // A successful NE remove callback still needs a fresh absence readback.
        // While that read is outstanding no successor can mutate preferences.
        let removal = VpnPreferenceMutation()
        let removalID = freshVpnRequestID("remove")
        let oldUnsubmitted: [String: Any] = ["requestID": profile["requestID"]!, "pending": false, "unsubmittedIdentity": profile]
        let pendingRemoval: [String: Any] = ["requestID": removalID, "pending": true,
            "operation": "remove", "previousPreferenceIntent": oldUnsubmitted]
        let legacyRemoval: [String: Any] = ["requestID": removalID, "pending": true]
        var pendingSave = oldUnsubmitted
        pendingSave["pending"] = true

        assert(vpnReconciledRemovalIntent(pendingSave, profileAbsent: true) == nil)
        assert(vpnReconciledRemovalIntent(pendingRemoval, profileAbsent: false) == nil)
        assert(vpnReconciledRemovalIntent(pendingRemoval, expectedRequestID: oldHostRequest, profileAbsent: true) == nil)
        let coldAbsent = vpnReconciledRemovalIntent(pendingRemoval, profileAbsent: true)
        assert(vpnPreferencePending(coldAbsent) == false && coldAbsent?["unsubmittedIdentity"] == nil)
        assert(vpnPreferencePending(vpnReconciledRemovalIntent(legacyRemoval, profileAbsent: true)) == false)

        assert(removal.begin(removalID))
        assert(!removal.begin(newHostRequest))
        assert(removal.reconcileRemoval(oldHostRequest, profileExists: .success(false)) { _ in
            preconditionFailure("A stale removal must not reconcile the current intent")
        } == nil)
        let failedReadbacks: [Result<Bool, Error>] = [.success(true), .failure(NSError(domain: "Test", code: 1))]
        for readback in failedReadbacks {
            var preserved: [String: Any]?
            let failed = removal.reconcileRemoval(removalID, profileExists: readback) { absent in
                preserved = vpnReconciledRemovalIntent(pendingRemoval, expectedRequestID: removalID, profileAbsent: absent)
            }
            if case .failure? = failed {} else { preconditionFailure("Unverified removal accepted") }
            assert(vpnProfileWasNeverSubmitted(preference: preserved, identity: profile, report: nil))
            assert(removal.begin(removalID))
        }
        assert(removal.finish(removalID))
        assert(removal.begin(newHostRequest))
        var reconciledIntent = false
        let absent = removal.reconcileRemoval(newHostRequest, profileExists: .success(false)) { profileAbsent in
            reconciledIntent = profileAbsent
        }
        if case .success? = absent {} else { preconditionFailure("Absent profile was not confirmed") }
        assert(reconciledIntent && !removal.pending)

        var replaced = profile
        replaced["sessionID"] = "session-b"
        let wrongSession = vpnSessionEvidence(profileIdentity: replaced, report: report)
        assert(wrongSession["runtimeStopped"] == nil)
        assert(wrongSession["ownership"] as? String == "profileMatchedUnattested")

        let live = TunnelLifecycle()
        let liveGeneration = try live.start(identity)
        try admitRuntimeFixture(live, generation: liveGeneration)
        assert(live.complete(liveGeneration, phase: "running", stopped: false))
        let observed = live.observeSession(identity: identity, nonce: "fresh-nonce", expectedGeneration: liveGeneration)!
        let observation = try JSONSerialization.jsonObject(with: JSONEncoder().encode(observed)) as! [String: Any]
        let liveEvidence = vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile,
            observation: observation, nonce: "fresh-nonce", expectedGeneration: liveGeneration)!
        assert(liveEvidence["extensionGeneration"] as? NSNumber == NSNumber(value: liveGeneration))
        assert(liveEvidence["cleanupEvidence"] as? String == "CleanupUnknown")
        assert(vpnLiveEvidence(profileIdentity: replaced, expectedIdentity: profile, observation: observation,
            nonce: "fresh-nonce", expectedGeneration: liveGeneration) == nil)
        assert(vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile, observation: observation,
            nonce: "stale-nonce", expectedGeneration: liveGeneration) == nil)
        assert(vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile, observation: observation,
            nonce: "fresh-nonce", expectedGeneration: liveGeneration + 1) == nil)
        let failedActivation = TunnelLifecycle()
        let failedActivationGeneration = try failedActivation.start(identity)
        let sourceError = "start or reload service: construct service instance: initial runtime source preparation failed: INVALID_SOURCE route.rule_set[1]"
        assert(failedActivation.complete(failedActivationGeneration, phase: "failed", stopped: true, error: sourceError))
        let failedWire = try JSONSerialization.jsonObject(with: JSONEncoder().encode(
            failedActivation.observeSession(identity: identity, nonce: "activate", expectedGeneration: failedActivationGeneration)!)) as! [String: Any]
        assert(vpnFailedActivationRuleSourceError(identity: profile, observation: failedWire,
            nonce: "activate", generation: failedActivationGeneration) == sourceError)
        assert(vpnFailedActivationRuleSourceError(identity: replaced, observation: failedWire,
            nonce: "activate", generation: failedActivationGeneration) == nil)
        assert(vpnFailedActivationRuleSourceError(identity: profile, observation: failedWire,
            nonce: "activate", generation: failedActivationGeneration + 1) == nil)
        assert(vpnFailedActivationRuleSourceError(identity: profile, observation: failedWire,
            nonce: "stale", generation: failedActivationGeneration) == nil)
        let failedReport = failedWire["report"] as! [String: Any]
        assert(vpnFailedActivationRuleSourceError(identity: profile, report: failedReport,
            generation: failedActivationGeneration) == sourceError)
        assert(vpnFailedActivationRuleSourceError(identity: profile, report: failedReport,
            generation: failedActivationGeneration + 1) == nil)
        let other = TunnelIdentity(sessionID: "session-b", requestID: "start-b", configDigest: "digest-b")
        assert(live.observeSession(identity: other, nonce: "fresh-nonce") == nil)
        assert(live.observeSession(identity: identity, nonce: "") == nil)
        let changedGeneration = try live.reload()
        assert(live.observeSession(identity: identity, nonce: "fresh-nonce", expectedGeneration: liveGeneration) == nil)
        try admitRuntimeFixture(live, generation: changedGeneration)
        assert(live.complete(changedGeneration, phase: "running", stopped: false))
        live.settingsUncertain(changedGeneration, "late system settings")
        let uncertainObservation = try JSONSerialization.jsonObject(with: JSONEncoder().encode(
            live.observeSession(identity: identity, nonce: "fresh-nonce")!)) as! [String: Any]
        assert(vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile,
            observation: uncertainObservation, nonce: "fresh-nonce") == nil)

        // Actual JSON serialization of first-read (no generation yet) and bound
        // reads. Optional values must never be boxed into the provider message.
        let firstMessage = vpnObservationMessage(identity: profile, nonce: "first")
        let firstWire = try JSONSerialization.jsonObject(with: JSONSerialization.data(withJSONObject: firstMessage)) as! [String: Any]
        assert(firstWire["extensionGeneration"] == nil)
        let boundMessage = vpnObservationMessage(identity: profile, nonce: "bound", expectedGeneration: 41)
        let boundWire = try JSONSerialization.jsonObject(with: JSONSerialization.data(withJSONObject: boundMessage)) as! [String: Any]
        assert((boundWire["extensionGeneration"] as? NSNumber)?.uint64Value == 41)

        // These are the admission and continuation predicates used at the four
        // real NE boundaries: load, save, reload, and start already submitted.
        for boundary in ["load", "save", "reload", "submitted"] {
            let admission = VpnStartAdmission()
            let intent = admission.admit("start-" + boundary)!
            let write = VpnPreferenceMutation()
            if boundary == "save" { assert(write.begin(intent.requestID)) }
            if boundary == "submitted" { intent.submitted(profile) }
            admission.revoke(intent.requestID, pending: intent)
            assert(!intent.allowsContinuation) // Late preference callbacks cannot start.
            assert(intent.finish())
            assert(!intent.finish()) // Both timeout and late callback are terminal once.
            assert(!intent.mayStop(replaced)) // A late stop may never address B.
            assert(intent.mayStop(profile) == (boundary == "submitted"))
            if boundary == "save" {
                assert(write.pending) // Revocation cannot erase an unknown OS write.
                assert(!write.finish("start-b"))
                assert(write.finish(intent.requestID)) // Late save still reconciles A.
            }
        }
        let admission = VpnStartAdmission()
        admission.revoke("start-a", pending: nil)
        assert(admission.admit("start-a") == nil) // Stop dispatch can precede Start.
        assert(admission.admit("start-a") == nil) // Even a repeated late dispatch stays revoked.
        let bIntent = admission.admit("start-b")!
        admission.revoke("start-a", pending: bIntent)
        assert(bIntent.allowsContinuation)
        let readyBeforeRevoke = VpnStartIntent("ready-a")
        readyBeforeRevoke.submitted(profile)
        assert(readyBeforeRevoke.finish())
        admission.revoke("ready-a", pending: readyBeforeRevoke)
        assert(readyBeforeRevoke.revoked)
        assert(readyBeforeRevoke.mayStop(profile)) // Ready callback may precede revoke dispatch.
        assert(!readyBeforeRevoke.mayStop(replaced))
        for index in 0...64 { admission.revoke("never-dispatched-\(index)", pending: nil) }
        assert(admission.admit("never-dispatched-0") == nil)
        assert(admission.admit("new-after-capacity") == nil) // Fail closed, no unsafe eviction.

        assert(vpnForegroundFailure(appActive: true, foregroundScene: true) == nil)
        assert(vpnForegroundFailure(appActive: false, foregroundScene: true)?.hasPrefix("ForegroundRequired:") == true)
        assert(vpnForegroundFailure(appActive: true, foregroundScene: false)?.hasPrefix("ForegroundRequired:") == true)
        // Permission may save a profile while UIKit is inactive. Only a reconciled
        // write of this exact profile, with no attempted submission, permits retry.
        let savedUnsubmitted: [String: Any] = [
            "requestID": profile["requestID"]!, "pending": false, "unsubmittedIdentity": profile,
        ]
        assert(vpnProfileWasNeverSubmitted(preference: savedUnsubmitted, identity: profile, report: nil))
        assert(!vpnProfileWasNeverSubmitted(preference: savedUnsubmitted, identity: replaced, report: nil))
        assert(!vpnProfileWasNeverSubmitted(preference: savedUnsubmitted, identity: [:], report: nil))
        let olderIdentity: [String: Any] = ["sessionID": "session-old", "requestID": "start-old", "configDigest": profile["configDigest"]!]
        var olderReport: [String: Any] = ["identity": olderIdentity, "generation": 1,
            "lifecycle": "running", "operationRequestID": "start-old"]
        assert(vpnProfileWasNeverSubmitted(preference: savedUnsubmitted, identity: profile, report: olderReport))
        let ambiguousIdentities: [[String: Any]] = [[:], ["sessionID": "session-old", "requestID": "start-old"], profile,
            olderIdentity.merging(["sessionID": "session-a"]) { _, new in new },
            olderIdentity.merging(["requestID": "start-a"]) { _, new in new }]
        for ambiguous in ambiguousIdentities {
            olderReport["identity"] = ambiguous
            assert(!vpnProfileWasNeverSubmitted(preference: savedUnsubmitted, identity: profile, report: olderReport))
        }
        olderReport["identity"] = olderIdentity
        olderReport["operationRequestID"] = profile["requestID"]
        assert(!vpnProfileWasNeverSubmitted(preference: savedUnsubmitted, identity: profile, report: olderReport))
        olderReport["operationRequestID"] = "start-old"
        olderReport["generation"] = true
        assert(!vpnProfileWasNeverSubmitted(preference: savedUnsubmitted, identity: profile, report: olderReport))
        var pendingUnsubmitted = savedUnsubmitted
        pendingUnsubmitted["pending"] = true
        assert(!vpnProfileWasNeverSubmitted(preference: pendingUnsubmitted, identity: profile, report: nil))
        for invalidPending in [0, 1] {
            pendingUnsubmitted["pending"] = NSNumber(value: invalidPending)
            assert(vpnPreferencePending(pendingUnsubmitted) == nil)
            assert(!vpnProfileWasNeverSubmitted(preference: pendingUnsubmitted, identity: profile, report: nil))
        }
        var submitted = savedUnsubmitted
        submitted.removeValue(forKey: "unsubmittedIdentity")
        assert(!vpnProfileWasNeverSubmitted(preference: submitted, identity: profile, report: nil))
        let denied = NSError(domain: NSPOSIXErrorDomain, code: 1)
        assert(vpnStartFailure(denied, stage: "save").hasPrefix("PermissionDenied:"))
        let cancelledPermit = NSError(domain: NSCocoaErrorDomain, code: NSUserCancelledError)
        assert(vpnStartFailure(cancelledPermit, stage: "save").hasPrefix("PermissionDenied:"))
        let permissionReceipt = NSError(domain: "NEVPNErrorDomain", code: 5)
        assert(vpnStartFailure(permissionReceipt, stage: "save").hasPrefix("PermissionDenied:"))
        assert(vpnStartFailure(permissionReceipt, stage: "load").hasPrefix("StartupFailed:"))
        let unknownSave = NSError(domain: "NEVPNErrorDomain", code: 4)
        assert(vpnStartFailure(unknownSave, stage: "save").hasPrefix("StartupFailed:"))
        assert(vpnStartFailure(denied, stage: "load").hasPrefix("StartupFailed:"))
        let timeout = NSError(domain: "PolarisVPN", code: 1, userInfo: [NSLocalizedDescriptionKey: "timed out"])
        assert(vpnStartFailure(timeout, stage: "save").hasPrefix("StartupFailed:"))
        try storeRetirementCases()
        try quickStartCases()
        print("iOS lifecycle counterexamples passed: exact live observation, permission attribution, foreground, four pending-start revoke boundaries, late Stop(A)/Start(B), durable preference uncertainty, receipt ordering, sticky close failure, CleanupUnknown")
    }

    static func storeRetirementCases() throws {
        let digest = String(repeating: "d", count: 64)
        let profile: [String: Any] = ["sessionID": "scope-session", "requestID": "scope-start", "configDigest": digest]
        let identity = TunnelIdentity(sessionID: "scope-session", requestID: "scope-start", configDigest: digest)
        let node: [String: Any] = ["tag": "ts-a", "stateDirectory": "/private/group/ts-a",
            "stateFile": "/private/group/ts-a/tailscaled.state", "writerState": "SealedDrained",
            "stateFileState": "Regular", "stateFileRevision": String(repeating: "a", count: 64),
            "profileState": "Bound", "profileFingerprint": String(repeating: "b", count: 64)]
        let first: [String: Any] = ["runNonce": String(repeating: "1", count: 64), "configDigest": digest,
            "terminal": "SealedDrained", "censusComplete": true, "nodes": [node]]
        let second: [String: Any] = ["runNonce": String(repeating: "2", count: 64), "configDigest": digest,
            "terminal": "NoStoreConstruction", "censusComplete": true, "nodes": [[String: Any]]()]
        let export: [String: Any] = ["contractVersion": "polaris-ts-auth-writer-retirement-v1",
            "globalCleanupEvidence": "CleanupUnknown", "instances": [first, second]]
        func raw(_ value: [String: Any]) throws -> String {
            String(decoding: try JSONSerialization.data(withJSONObject: value), as: UTF8.self)
        }
        let lifecycle = TunnelLifecycle()
        let start = try lifecycle.start(identity)
        try admitRuntimeFixture(lifecycle, generation: start)
        assert(lifecycle.complete(start, phase: "running", stopped: false))
        var received: TunnelObservation?
        assert(!lifecycle.prepareStop(identity: identity, requestID: "scope-stop", nonce: "scope-nonce",
            expectedGeneration: start + 1, observation: { received = $0 }))
        assert(!lifecycle.prepareStop(identity: identity, requestID: "scope-stop", nonce: "",
            observation: { received = $0 }))
        assert(lifecycle.prepareStop(identity: identity, requestID: "scope-stop", nonce: "scope-nonce",
            expectedGeneration: start, observation: {
                received = $0
                assert(lifecycle.report().generation == $0?.report.generation) // Callback runs outside the original lock.
            }))
        assert(received == nil) // prepareStop is not terminal proof or immediate success.
        assert(!lifecycle.prepareStop(identity: identity, requestID: "other-stop", nonce: "other-nonce", observation: { received = $0 }))
        do { _ = try lifecycle.reload(); assertionFailure("Reload admitted between exact prepareStop and Stop") } catch {}
        let stop = lifecycle.stop()!
        lifecycle.retainTailscaleStoreScope(try raw(export), identity: identity)
        assert(lifecycle.complete(stop, phase: "stopped", stopped: true))
        assert(received?.observationNonce == "scope-nonce")
        let observation = try JSONSerialization.jsonObject(with: JSONEncoder().encode(received!)) as! [String: Any]
        let result = vpnRetirementEvidence(profileIdentity: profile, expectedIdentity: profile,
            observation: observation, nonce: "scope-nonce", stopRequestID: "scope-stop", expectedGeneration: start)!
        var nextRun = profile; nextRun["requestID"] = "next-start"
        let current = vpnRuntimeIdentity(profile: profile, preference: vpnRunIntent(profile: profile, run: nextRun))
        assert(vpnRetirementEvidence(profileIdentity: current, expectedIdentity: profile, observation: observation,
            nonce: "scope-nonce", stopRequestID: "scope-stop", expectedGeneration: start) == nil)
        let wire = result["tailscaleStoreRetirement"] as! [String: Any]
        assert((wire["storeRetirement"] as! [String: Any])["instances"] as? [[String: Any]] != nil)
        assert(((wire["storeRetirement"] as! [String: Any])["instances"] as! [[String: Any]]).count == 2)
        assert(result["cleanupEvidence"] as? String == "CleanupUnknown")
        for (nonce, request, generation) in [("old-nonce", "scope-stop", start), ("scope-nonce", "old-stop", start),
            ("scope-nonce", "scope-stop", start + 1)] {
            assert(vpnRetirementEvidence(profileIdentity: profile, expectedIdentity: profile, observation: observation,
                nonce: nonce, stopRequestID: request, expectedGeneration: generation) == nil)
        }
        var changed = profile; changed["sessionID"] = "other-session"
        assert(vpnRetirementEvidence(profileIdentity: changed, expectedIdentity: profile, observation: observation,
            nonce: "scope-nonce", stopRequestID: "scope-stop") == nil)
        let report = observation["report"] as! [String: Any]
        let stopped = vpnSessionEvidence(profileIdentity: profile, report: report, stopRequestID: "scope-stop")
        assert(stopped["tailscaleStoreRetirement"] == nil && stopped["tailscaleStoreScope"] == nil)
        var emptyCensus = export; emptyCensus["instances"] = [second]
        var emptyReport = report; emptyReport["tailscaleStoreScope"] = try raw(emptyCensus)
        let observedStop = vpnSessionEvidence(profileIdentity: profile, report: emptyReport, stopRequestID: "scope-stop")
        let ordinaryRuns = (observedStop["tailscaleStoreScope"] as? [String: Any])?["instances"] as? [[String: Any]]
        assert(ordinaryRuns?.first?["runNonce"] as? String == second["runNonce"] as? String)
        assert(observedStop["tailscaleStoreRetirement"] == nil && observedStop["cleanupEvidence"] as? String == "CleanupUnknown")
        assert(vpnSessionEvidence(profileIdentity: profile, report: emptyReport, stopRequestID: "other-stop")["tailscaleStoreScope"] == nil)
        emptyReport["stopSourceGeneration"] = nil
        emptyReport["operationRequestID"] = "scope-start"
        assert(vpnSessionEvidence(profileIdentity: profile, report: emptyReport)["tailscaleStoreScope"] != nil)
        assert(vpnSessionEvidence(profileIdentity: profile, report: emptyReport, stopRequestID: "scope-start")["tailscaleStoreScope"] == nil)
        for (field, value) in [("cleanupError", "Close failed"), ("lastError", "timed out"), ("lifecycle", "uncertain")] {
            var failed = report; failed[field] = value
            assert(vpnRetirementEvidence(profileIdentity: profile, expectedIdentity: profile,
                observation: ["observationNonce": "scope-nonce", "report": failed], nonce: "scope-nonce", stopRequestID: "scope-stop") == nil)
        }
        var badExports = [[String: Any]]()
        var empty = export; empty["instances"] = [[String: Any]](); badExports.append(empty)
        var duplicate = export; duplicate["instances"] = [first, first]; badExports.append(duplicate)
        var partial = first; partial["censusComplete"] = false
        var partialExport = export; partialExport["instances"] = [partial, second]; badExports.append(partialExport)
        for (key, value) in [("stateDirectory", "/private/../ts-a"), ("stateFile", "/wrong/tailscaled.state"),
            ("writerState", "Unknown"), ("stateFileRevision", "stale"), ("profileFingerprint", "wrong"), ("stateFileState", "Missing")] {
            var invalid = node; invalid[key] = value
            var instance = first; instance["nodes"] = [invalid]
            var candidate = export; candidate["instances"] = [instance, second]; badExports.append(candidate)
        }
        for candidate in badExports {
            var failed = report; failed["tailscaleStoreScope"] = try raw(candidate)
            assert(vpnTailscaleStoreExport(report: failed, configDigest: digest, terminal: true) == nil)
        }
        var activeNode = node
        activeNode["writerState"] = "Unknown"; activeNode["stateFileState"] = "Unknown"; activeNode["stateFileRevision"] = ""
        activeNode["profileState"] = "Unknown"; activeNode["profileFingerprint"] = ""
        var activeInstance = first; activeInstance["terminal"] = "Unknown"; activeInstance["censusComplete"] = false; activeInstance["nodes"] = [activeNode]
        var activeExport = export; activeExport["instances"] = [activeInstance]
        var activeReport = report; activeReport["tailscaleStoreScope"] = try raw(activeExport)
        assert(vpnTailscaleStoreExport(report: activeReport, configDigest: digest, terminal: false) != nil)
        assert(vpnTailscaleStoreExport(report: activeReport, configDigest: digest, terminal: true) == nil)
        let preSubmit = VpnStartIntent("permission-denied-start")
        assert(preSubmit.noStoreTerminal() == nil)
        assert(preSubmit.finish())
        assert(preSubmit.noStoreTerminal()?["requestID"] as? String == "permission-denied-start")
        assert(!preSubmit.allowsContinuation)
        let attempted = VpnStartIntent("throwing-submission")
        attempted.submitted(profile) // Must happen before crossing startVPNTunnel, including throws.
        assert(attempted.finish())
        assert(attempted.noStoreTerminal() == nil)
        print("iOS TS Store retirement seam cases passed: deferred original Stop, full two-run census, exact nonce/generation, canonical paths, active Unknown, old-file exclusion, actual non-submission intent")
    }
    /// A widget, Control Center or Settings start may only repeat the run the App last activated, once its provider is gone.
    static func quickStartCases() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: root) }
        func save(_ value: [String: Any], _ name: String) throws {
            try JSONSerialization.data(withJSONObject: value).write(to: root.appendingPathComponent(name))
        }
        func refused(_ message: String) { assert((try? vpnQuickStart(in: root, profile: profileFields)) == nil, message) }
        let config = "{\"outbounds\":[]}"
        let retained = VpnQuickStart(sourceIdentity: String(repeating: "a", count: 40), configContent: config, measurementCapture: "capture")
        let digest = retained.configDigest
        let profile = TunnelIdentity(sessionID: "first-session", requestID: "first-start", configDigest: String(repeating: "c", count: 64))
        let profileFields = profile.fields
        let run = TunnelIdentity(sessionID: "app-session", requestID: "app-start", configDigest: digest)
        let intent = vpnRunIntent(profile: profileFields, run: run.fields)
        func export(_ contract: String, terminal: String, nodes: [[String: Any]] = []) throws -> String {
            String(decoding: try JSONSerialization.data(withJSONObject: ["contractVersion": contract,
                "globalCleanupEvidence": "CleanupUnknown", "instances": [["runNonce": String(repeating: "1", count: 64),
                "configDigest": digest, "terminal": terminal, "censusComplete": true, "nodes": nodes]]]), as: UTF8.self)
        }
        let authContract = "polaris-ts-auth-writer-retirement-v1", directoryContract = "polaris-ts-directory-retirement-v1"

        let lifecycle = TunnelLifecycle()
        let start = try lifecycle.start(run)
        try admitRuntimeFixture(lifecycle, generation: start)
        assert(lifecycle.complete(start, phase: "running", stopped: false))
        retained.write(in: root)
        try save(intent, "vpn-preference-intent.json")
        func publish() throws { try JSONEncoder().encode(lifecycle.report()).write(to: root.appendingPathComponent("tunnel-lifecycle.json")) }
        try publish()
        refused("a run that never stopped was repeated")
        let stopping = lifecycle.stop()!
        lifecycle.retainTailscaleStoreScope(try export(authContract, terminal: "NoStoreConstruction"), identity: run)
        lifecycle.complete(stopping, phase: "stopped", stopped: true)
        try publish()

        // `quick_connect.rs` writes the digest only while the saved settings mean the confirmed connection.
        refused("a connection the App never confirmed was repeated")
        let saved = Data("{\"proxyMode\":\"smart\"}".utf8), settings = root.appendingPathComponent("config.json")
        try saved.write(to: settings)
        let confirmed: [String: Any] = ["proxyMode": "smart", "configDigest": VpnQuickStart.digest(saved)]
        try save(confirmed, "quick-connect.json")
        _ = try vpnQuickStart(in: root, profile: profileFields)
        try Data("{\"proxyMode\":\"global\"}".utf8).write(to: settings)
        refused("settings changed after the connection were ignored")
        try saved.write(to: settings)
        try save(confirmed.filter { $0.key != "configDigest" }, "quick-connect.json")
        refused("an edit that is not applied was ignored")
        try save(confirmed, "quick-connect.json")

        let admitted = try vpnQuickStart(in: root, profile: profileFields)
        assert(admitted.start.configContent == config && admitted.start.measurementCapture == "capture")
        let record = try JSONDecoder().decode(TunnelStartIntentRecord.self, from: JSONSerialization.data(withJSONObject: admitted.intent))
        assert(record.authorizes(profile: profile, run: record.runIdentity))
        assert(record.runIdentity.configDigest == digest && record.runIdentity.sessionID != run.sessionID)
        let again = try vpnQuickStart(in: root, profile: profileFields)
        assert(again.intent["requestID"] as? String != admitted.intent["requestID"] as? String)
        // A start that died before its first report is no obstacle: the last report still names the last provider.
        try save(admitted.intent, "vpn-preference-intent.json")
        _ = try vpnQuickStart(in: root, profile: profileFields)
        try save(["requestID": "app-start", "pending": true], "vpn-preference-intent.json")
        refused("a pending preference write was ignored")
        try save(intent, "vpn-preference-intent.json")
        assert((try? vpnQuickStart(in: root, profile: ["sessionID": "x"])) == nil)

        let report = try JSONSerialization.jsonObject(with: Data(contentsOf: root.appendingPathComponent("tunnel-lifecycle.json"))) as! [String: Any]
        let tailscale: [String: Any] = ["tag": "ts-a", "stateDirectory": "/private/group/ts-a",
            "stateFile": "/private/group/ts-a/tailscaled.state", "writerState": "SealedDrained", "stateFileState": "Regular",
            "stateFileRevision": digest, "profileState": "Bound", "profileFingerprint": digest]
        let drained: [String: Any] = ["tag": "ts-a", "stateDirectory": "/managed/ts-a", "directoryIdentity": "unix:1:2:1:3",
            "incarnation": String(repeating: "c", count: 32), "directoryEpoch": String(repeating: "e", count: 32),
            "writerState": "SealedDrained", "censusVersion": 1, "failure": ""]
        var withStore = report
        withStore["tailscaleStoreScope"] = try export(authContract, terminal: "SealedDrained", nodes: [tailscale])
        withStore["tailscaleDirectoryScope"] = try export(directoryContract, terminal: "SealedDrained", nodes: [drained])
        try save(withStore, "tunnel-lifecycle.json")
        _ = try vpnQuickStart(in: root, profile: profileFields)
        var writing = drained; writing["writerState"] = "Unknown"
        withStore["tailscaleDirectoryScope"] = try export(directoryContract, terminal: "SealedDrained", nodes: [writing])
        try save(withStore, "tunnel-lifecycle.json")
        refused("a Tailscale directory still in use was reopened")
        for (field, value) in [("lifecycle", "failed"), ("cleanupError", "core close failed"), ("tailscaleStoreScope", "")] {
            var bad = report; bad[field] = value
            try save(bad, "tunnel-lifecycle.json")
            refused("\(field) was ignored")
        }
        try save(report, "tunnel-lifecycle.json")

        // After a crash, a kill or a restart of the phone there is no clean report. Tailscale state may be
        // reopened once no process holds the FIFO, and never while one does.
        let fifo = root.appendingPathComponent(TunnelProviderWitness.leafName).path
        guard mkfifo(fifo, 0o600) == 0, let witness = TunnelProviderWitness.at(fifo) else { throw POSIXError(.EIO) }
        for phase in ["starting", "running", "failed", "uncertain"] {
            var dead = withStore
            dead["lifecycle"] = phase; dead["runtimeStopped"] = phase == "failed"; dead["lastError"] = "killed"
            dead["providerWitness"] = ["device": witness.device, "inode": witness.inode]
            try save(dead, "tunnel-lifecycle.json")
            assert(vpnLastStartFailed(in: root) == (phase == "failed"))
            let reader = open(fifo, O_RDONLY | O_NONBLOCK | O_CLOEXEC)
            guard reader >= 0 else { throw POSIXError(.EIO) }
            refused("a live \(phase) provider was joined by a second one")
            Darwin.close(reader)
            _ = try vpnQuickStart(in: root, profile: profileFields)
            dead["providerWitness"] = ["device": witness.device + 1, "inode": witness.inode]
            try save(dead, "tunnel-lifecycle.json")
            _ = try vpnQuickStart(in: root, profile: profileFields)
            dead["providerWitness"] = ["device": witness.device, "inode": witness.inode + 1]
            try save(dead, "tunnel-lifecycle.json")
            refused("another FIFO stood in for the \(phase) provider")
        }

        // Repeated checkpoints and the next command server count each server's use once.
        assert(VpnTrafficTotal.read(in: root) == nil)
        try Data("[7,7]".utf8).write(to: root.appendingPathComponent("quick-traffic.json"))
        assert(VpnTrafficTotal.read(in: root) == nil, "the last session of an earlier version is not a total")
        let install = VpnTrafficTotal()
        let earlierRun = VpnTrafficTotal(download: 100, upload: 10, cellular: 30, nonCellular: 70,
                                         connectionsSucceeded: 12, connectionsFailed: 2)
        install.adding(VpnTrafficTotal(download: 40, upload: 4, cellular: 6, nonCellular: 30,
                                       connectionsSucceeded: 3)).write(in: root)
        install.adding(earlierRun).write(in: root)
        let earlier = VpnTrafficTotal.read(in: root)!
        assert(earlier == earlierRun)
        assert(earlier.cellular + earlier.nonCellular < earlier.download + earlier.upload)
        let firstSample = VpnTrafficTotal(download: 5, upload: 1, cellular: 4, nonCellular: 2,
                                          connectionsSucceeded: 1, connectionsFailed: 1)
        for _ in 0..<2 { earlier.adding(firstSample).write(in: root) }
        assert(VpnTrafficTotal.read(in: root) == VpnTrafficTotal(download: 105, upload: 11, cellular: 34, nonCellular: 72,
                                                                 connectionsSucceeded: 13, connectionsFailed: 3))
        let secondRun = VpnTrafficTotal(download: 30, upload: 3, cellular: 7, nonCellular: 25,
                                         connectionsSucceeded: 7, connectionsFailed: 2)
        earlier.adding(secondRun).write(in: root)
        let secondTotal = VpnTrafficTotal.read(in: root)
        assert(secondTotal == VpnTrafficTotal(download: 130, upload: 13, cellular: 37, nonCellular: 95,
                                               connectionsSucceeded: 19, connectionsFailed: 4))

        try save(["download": 200, "upload": 40], "quick-traffic.json")
        let legacy = VpnTrafficTotal.read(in: root)!
        assert(legacy == VpnTrafficTotal(download: 200, upload: 40))
        legacy.adding(secondRun).write(in: root)
        let migrated = VpnTrafficTotal.read(in: root)!
        assert(migrated == VpnTrafficTotal(download: 230, upload: 43, cellular: 7, nonCellular: 25,
                                           connectionsSucceeded: 7, connectionsFailed: 2))
        assert(migrated.adding(firstSample).nonCellular == 27)

        try save(["config": [String: Any]()], "quick-connect-applied.json")
        VpnQuickStart.forgetConfirmation(in: root)
        assert(!FileManager.default.fileExists(atPath: root.appendingPathComponent("quick-connect-applied.json").path))
        assert(FileManager.default.fileExists(atPath: root.appendingPathComponent(VpnQuickStart.leafName).path))
        try FileManager.default.removeItem(at: root.appendingPathComponent(VpnQuickStart.leafName))
        refused("a start without a retained configuration was admitted")
    }

    static func directoryRetirementCases() throws {
        let digest = String(repeating: "a", count: 64)
        let identity = TunnelIdentity(sessionID: "directory-session", requestID: "directory-start", configDigest: digest)
        let profile: [String: Any] = ["sessionID": identity.sessionID, "requestID": identity.requestID, "configDigest": digest]
        let node: [String: Any] = ["tag": "ts-a", "stateDirectory": "/managed/ts-a", "directoryIdentity": "unix:1:2:1:3",
            "incarnation": String(repeating: "c", count: 32), "directoryEpoch": String(repeating: "e", count: 32), "writerState": "Unknown", "censusVersion": 1, "failure": ""]
        func export(_ nodes: [[String: Any]], terminal: String = "Unknown") throws -> String {
            let value: [String: Any] = ["contractVersion": "polaris-ts-directory-retirement-v1", "globalCleanupEvidence": "CleanupUnknown",
                "instances": [["runNonce": String(repeating: "b", count: 64), "configDigest": digest,
                "terminal": terminal, "censusComplete": true, "nodes": nodes]]]
            return String(data: try JSONSerialization.data(withJSONObject: value), encoding: .utf8)!
        }
        let original = try export([node])
        var drained = node; drained["writerState"] = "SealedDrained"
        let terminal = try export([drained], terminal: "SealedDrained")
        let lifecycle = TunnelLifecycle()
        let generation = try lifecycle.start(identity)
        lifecycle.retainTailscaleDirectoryScope(original, identity: identity)
        try admitRuntimeFixture(lifecycle, generation: generation)
        assert(lifecycle.complete(generation, phase: "running", stopped: false))
        var response: TunnelObservation?
        assert(lifecycle.prepareStop(identity: identity, requestID: "stop-a", nonce: "nonce-a",
            expectedGeneration: generation, observation: { response = $0 }))
        // Admission cannot replace the frozen census between prepareStop and stop.
        lifecycle.retainTailscaleDirectoryScope("late-live", identity: identity)
        let stopping = lifecycle.stop()!
        lifecycle.retainTailscaleDirectoryScope(terminal, identity: identity, terminal: true)
        lifecycle.retainTailscaleDirectoryScope("late-close", identity: identity, terminal: true)
        assert(lifecycle.complete(stopping, phase: "stopped", stopped: true))
        let observation = try JSONSerialization.jsonObject(with: JSONEncoder().encode(response!)) as! [String: Any]
        func evidence(_ observed: [String: Any], nonce: String = "nonce-a") -> [String: Any]? {
            vpnDirectoryRetirementEvidence(profileIdentity: profile, expectedIdentity: profile,
                observation: observed, nonce: nonce, stopRequestID: "stop-a", expectedGeneration: generation)
        }
        assert(evidence(observation)?["tailscaleDirectoryRetirement"] != nil)
        var nextRun = profile; nextRun["requestID"] = "next-start"
        let current = vpnRuntimeIdentity(profile: profile, preference: vpnRunIntent(profile: profile, run: nextRun))
        assert(vpnDirectoryRetirementEvidence(profileIdentity: current, expectedIdentity: profile,
            observation: observation, nonce: "nonce-a", stopRequestID: "stop-a", expectedGeneration: generation) == nil)
        assert(evidence(observation)?["tailscaleStoreRetirement"] == nil)
        assert(evidence(observation, nonce: "replay") == nil)
        let report = observation["report"] as! [String: Any]
        assert(report["stopOriginalDirectoryScope"] as? String == original)
        assert(report["tailscaleDirectoryScope"] as? String == terminal)
        assert(vpnSessionEvidence(profileIdentity: profile, report: report)["tailscaleDirectoryRetirement"] == nil)
        for (field, replacement) in [("incarnation", String(repeating: "d", count: 32)),
                                     ("directoryIdentity", "unix:1:2:1:4"), ("directoryEpoch", String(repeating: "f", count: 32)),
                                     ("writerState", "Unknown"), ("failure", "timeout")] {
            var changed = drained; changed[field] = replacement
            var badReport = report; badReport["tailscaleDirectoryScope"] = try export([changed], terminal: "SealedDrained")
            var bad = observation; bad["report"] = badReport
            assert(evidence(bad) == nil)
        }
        for field in ["stopOriginalDirectoryScope", "tailscaleDirectoryScope"] {
            var badReport = report; badReport.removeValue(forKey: field)
            var bad = observation; bad["report"] = badReport
            assert(evidence(bad) == nil)
        }
        var badReport = report; badReport["lifecycle"] = "uncertain"
        var bad = observation; bad["report"] = badReport
        assert(evidence(bad) == nil)
        var missingEpoch = drained; missingEpoch.removeValue(forKey: "directoryEpoch")
        let missingEpochExport = try export([missingEpoch], terminal: "SealedDrained")
        assert(vpnTailscaleDirectoryExport(raw: missingEpochExport, configDigest: digest, terminal: true) == nil)
        var multiObservation = observation
        var multiReport = report
        for key in ["stopOriginalDirectoryScope", "tailscaleDirectoryScope"] {
            var value = try JSONSerialization.jsonObject(with: Data((report[key] as! String).utf8)) as! [String: Any]
            var runs = value["instances"] as! [[String: Any]]
            var old = runs[0]; old["runNonce"] = String(repeating: "f", count: 64)
            old["configDigest"] = String(repeating: "d", count: 64)
            runs.insert(old, at: 0); value["instances"] = runs
            multiReport[key] = String(data: try JSONSerialization.data(withJSONObject: value), encoding: .utf8)!
        }
        multiObservation["report"] = multiReport
        assert(evidence(multiObservation) != nil)
        let unknown = TunnelLifecycle()
        let first = try unknown.start(identity)
        unknown.retainTailscaleDirectoryScope(original, identity: identity)
        try admitRuntimeFixture(unknown, generation: first)
        assert(unknown.complete(first, phase: "running", stopped: false))
        assert(unknown.prepareStop(identity: identity, requestID: "stop-b", nonce: "nonce-b", observation: { _ in }))
        let final = unknown.stop()!
        unknown.retainTailscaleDirectoryScope(original, identity: identity, terminal: true)
        unknown.retainTailscaleDirectoryScope(terminal, identity: identity, terminal: true)
        assert(unknown.complete(final, phase: "stopped", stopped: true))
        assert(unknown.report().tailscaleDirectoryScope == original)
    }

    static func reloadCustodyCases() throws {
        let digest = String(repeating: "a", count: 64)
        let profile: [String: Any] = ["sessionID": "reload-session", "requestID": "reload-start", "configDigest": digest]
        let node: [String: Any] = ["tag": "ts-a", "stateDirectory": "/managed/ts-a", "stateFile": "/managed/ts-a/tailscaled.state",
            "writerState": "Unknown", "stateFileState": "Unknown", "stateFileRevision": "", "profileState": "Unknown", "profileFingerprint": ""]
        let current: [String: Any] = ["runNonce": String(repeating: "b", count: 64), "configDigest": digest,
            "terminal": "Unknown", "censusComplete": false, "nodes": [node]]
        var historical = current
        historical["runNonce"] = String(repeating: "c", count: 64)
        historical["configDigest"] = String(repeating: "d", count: 64)
        var oldNode = node; oldNode["writerState"] = "SealedDrained"
        historical["nodes"] = [oldNode]; historical["terminal"] = "SealedDrained"; historical["censusComplete"] = true
        let export: [String: Any] = ["contractVersion": "polaris-ts-auth-writer-retirement-v1",
            "globalCleanupEvidence": "CleanupUnknown", "instances": [historical, current]]
        let raw = String(data: try JSONSerialization.data(withJSONObject: export), encoding: .utf8)!
        var report: [String: Any] = ["identity": profile, "generation": 2, "lifecycle": "running",
            "runtimeStopped": false, "cleanupEvidence": "CleanupUnknown", "tailscaleStoreScope": raw]
        var observation: [String: Any] = ["observationNonce": "reload-nonce", "report": report]
        // Existing strict observation still rejects stale generation. Only the
        // dedicated reload adapter may pass a candidate to Rust custody checks.
        assert(vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile,
            observation: observation, nonce: "reload-nonce", expectedGeneration: 1) == nil)
        let fresh = vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile,
            observation: observation, nonce: "reload-nonce")
        assert(fresh?["tailscaleStoreScope"] != nil)
        assert(fresh?["tailscaleStoreRetirement"] == nil)
        assert(vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile,
            observation: observation, nonce: "replayed") == nil)
        assert(vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile,
            observation: observation, nonce: "reload-nonce", forColdAdoption: true) != nil)
        report["stopSourceGeneration"] = 2; observation["report"] = report
        assert(vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile,
            observation: observation, nonce: "reload-nonce", forColdAdoption: true) == nil)
        assert(vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile,
            observation: observation, nonce: "reload-nonce") != nil)
        report.removeValue(forKey: "stopSourceGeneration")
        var wrong = profile; wrong["sessionID"] = "another-owner"
        report["identity"] = wrong; observation["report"] = report
        assert(vpnLiveEvidence(profileIdentity: profile, expectedIdentity: profile,
            observation: observation, nonce: "reload-nonce") == nil)
    }

    // Inert managers and a bounded virtual clock drive the production-used
    // dispatch seam. No NE, provider IPC, Go worker or real timer is executed.
    private final class StopManager {
        let identity: [String: Any]
        var stops = 0
        init(_ identity: [String: Any]) { self.identity = identity }
    }
    private final class StopClock {
        private(set) var now: TimeInterval = 0
        private(set) var delays = [TimeInterval]()
        private var jobs = [(TimeInterval, () -> Void)]()
        func schedule(_ delay: TimeInterval, _ action: @escaping () -> Void) {
            delays.append(delay); jobs.append((now + delay, action))
        }
        func advance(to target: TimeInterval) {
            assert(target >= now)
            var executed = 0
            while let index = jobs.indices.min(by: { jobs[$0].0 < jobs[$1].0 }), jobs[index].0 <= target {
                let job = jobs.remove(at: index)
                now = job.0; executed += 1; assert(executed <= 8)
                job.1()
            }
            now = target
        }
    }
    private final class StopDispatchFixture {
        let original: StopManager
        var selected: StopManager
        let clock = StopClock()
        var current = true
        var automaticReload = true
        var observationThrows = false
        var recorded: (() -> Void)?
        var awaitingObservation = true
        var observation: [String: Any]?
        var observationPublications = 0
        var reloads = 0
        var failures = 0
        var callback: ((Data?) -> Void)?
        var reloadCallbacks = [(Result<StopManager, Error>) -> Void]()
        var lifecycle: TunnelLifecycle?
        var workerStopToken: UInt64?
        init(_ identity: [String: Any]) {
            let original = StopManager(identity)
            self.original = original; selected = original
        }
        func begin() {
            vpnPrepareOrdinaryStop(expected: original.identity, nonce: "dispatch-nonce",
                stopRequestID: "dispatch-stop", expectedGeneration: 1,
                isCurrent: { self.current },
                schedule: { self.clock.schedule($0, $1) },
                observe: { recorded, reply in
                    self.recorded = recorded
                    if self.observationThrows { throw NSError(domain: "inert-observation", code: 1) }
                    self.callback = reply
                    if let lifecycle = self.lifecycle {
                        let identity = TunnelIdentity(sessionID: self.original.identity["sessionID"] as! String,
                            requestID: self.original.identity["requestID"] as! String, configDigest: self.original.identity["configDigest"] as! String)
                        assert(lifecycle.prepareStop(identity: identity, requestID: "dispatch-stop", nonce: "dispatch-nonce",
                            expectedGeneration: 1, observation: { reply($0.flatMap { try? JSONEncoder().encode($0) }) }))
                    }
                },
                reload: { reply in
                    self.reloads += 1; self.reloadCallbacks.append(reply)
                    if self.automaticReload { reply(.success(self.selected)) }
                },
                identity: { $0.identity },
                retainObservation: {
                    self.observation = $0; self.observationPublications += 1; self.awaitingObservation = false
                },
                dispatch: {
                    $0.stops += 1
                    if let lifecycle = self.lifecycle { self.workerStopToken = lifecycle.stop() }
                },
                failure: { _ in self.failures += 1 })
        }
        func assertNoScopedProof() {
            let observed = observation ?? [:]
            assert(vpnRetirementEvidence(profileIdentity: original.identity, expectedIdentity: original.identity,
                observation: observed, nonce: "dispatch-nonce", stopRequestID: "dispatch-stop", expectedGeneration: 1) == nil)
            assert(vpnDirectoryRetirementEvidence(profileIdentity: original.identity, expectedIdentity: original.identity,
                observation: observed, nonce: "dispatch-nonce", stopRequestID: "dispatch-stop", expectedGeneration: 1) == nil)
        }
    }

    static func ordinaryStopDispatchCases() throws {
        let digest = String(repeating: "a", count: 64)
        let original: [String: Any] = ["sessionID": "a", "requestID": "start-a", "configDigest": digest]
        var successor = original; successor["sessionID"] = "successor"
        func raw(_ value: [String: Any]) throws -> Data { try JSONSerialization.data(withJSONObject: value) }
        func text(_ value: [String: Any]) throws -> String { String(data: try raw(value), encoding: .utf8)! }
        let run = String(repeating: "b", count: 64)
        let store: [String: Any] = ["contractVersion": "polaris-ts-auth-writer-retirement-v1",
            "globalCleanupEvidence": "CleanupUnknown", "instances": [["runNonce": run, "configDigest": digest,
            "terminal": "NoStoreConstruction", "censusComplete": true, "nodes": [[String: Any]]()]]]
        let node: [String: Any] = ["tag": "ts-a", "stateDirectory": "/managed/ts-a", "directoryIdentity": "unix:1:2:1:3",
            "incarnation": String(repeating: "c", count: 32), "directoryEpoch": String(repeating: "e", count: 32),
            "writerState": "Unknown", "censusVersion": 1, "failure": ""]
        func directory(_ terminal: Bool) throws -> String {
            var scopedNode = node
            scopedNode["writerState"] = terminal ? "SealedDrained" : "Unknown"
            return try text(["contractVersion": "polaris-ts-directory-retirement-v1", "globalCleanupEvidence": "CleanupUnknown",
                "instances": [["runNonce": run, "configDigest": digest, "terminal": terminal ? "SealedDrained" : "Unknown",
                "censusComplete": true, "nodes": [scopedNode]]]])
        }
        let terminalReport: [String: Any] = ["identity": original, "operationRequestID": "dispatch-stop",
            "lifecycle": "stopped", "runtimeStopped": true, "cleanupEvidence": "CleanupUnknown",
            "stopSourceGeneration": 1, "generation": 2, "tailscaleStoreScope": try text(store),
            "stopOriginalDirectoryScope": try directory(false), "tailscaleDirectoryScope": try directory(true)]
        let valid: [String: Any] = ["observationNonce": "dispatch-nonce", "report": terminalReport]
        let validBytes = try raw(valid)

        // No provider reply before the fallback: Stop is dispatched once, but
        // the original terminal-response channel remains open while active.
        let timeout = StopDispatchFixture(original); timeout.begin()
        assert(timeout.clock.delays == [2])
        timeout.clock.advance(to: 1.999)
        assert(timeout.original.stops == 0 && timeout.reloads == 0 && timeout.awaitingObservation)
        timeout.clock.advance(to: 2)
        assert(timeout.original.stops == 1 && timeout.reloads == 1 && timeout.failures == 0)
        assert(timeout.awaitingObservation && timeout.observation == nil && timeout.observationPublications == 0)
        timeout.assertNoScopedProof()
        timeout.callback?(validBytes)
        let terminal = timeout.observation!
        assert(vpnRetirementEvidence(profileIdentity: original, expectedIdentity: original, observation: terminal,
            nonce: "dispatch-nonce", stopRequestID: "dispatch-stop", expectedGeneration: 1) != nil)
        assert(vpnDirectoryRetirementEvidence(profileIdentity: original, expectedIdentity: original, observation: terminal,
            nonce: "dispatch-nonce", stopRequestID: "dispatch-stop", expectedGeneration: 1) != nil)
        timeout.callback?(validBytes); timeout.callback?(nil); timeout.clock.advance(to: 4)
        assert(timeout.original.stops == 1 && timeout.reloads == 2 && timeout.observationPublications == 1)
        assert(!timeout.awaitingObservation)

        // Real protocol ordering through the existing production lifecycle:
        // prepareStop registers its callback without ACK; NE Stop goes out as soon as
        // the provider shows the record, not after the fallback; the normal worker then
        // publishes exports and completes Stop.
        let lifecycle = TunnelLifecycle()
        let boundIdentity = TunnelIdentity(sessionID: "a", requestID: "start-a", configDigest: digest)
        let generation = try lifecycle.start(boundIdentity)
        assert(generation == 1)
        lifecycle.retainTailscaleStoreScope(try text(store), identity: boundIdentity)
        lifecycle.retainTailscaleDirectoryScope(try directory(false), identity: boundIdentity)
        try admitRuntimeFixture(lifecycle, generation: generation)
        assert(lifecycle.complete(generation, phase: "running", stopped: false))
        let worker = StopDispatchFixture(original); worker.lifecycle = lifecycle; worker.begin()
        assert(worker.callback != nil && worker.observation == nil && worker.workerStopToken == nil)
        worker.recorded?(); worker.recorded?()
        assert(worker.original.stops == 1 && worker.clock.now == 0)
        worker.clock.advance(to: 2)
        assert(worker.original.stops == 1 && worker.workerStopToken != nil && worker.awaitingObservation)
        assert(worker.observationPublications == 0)
        lifecycle.retainTailscaleStoreScope(try text(store), identity: boundIdentity)
        lifecycle.retainTailscaleDirectoryScope(try directory(true), identity: boundIdentity, terminal: true)
        assert(lifecycle.complete(worker.workerStopToken!, phase: "stopped", stopped: true))
        let completed = worker.observation!
        assert(vpnRetirementEvidence(profileIdentity: original, expectedIdentity: original, observation: completed,
            nonce: "dispatch-nonce", stopRequestID: "dispatch-stop", expectedGeneration: generation) != nil)
        assert(vpnDirectoryRetirementEvidence(profileIdentity: original, expectedIdentity: original, observation: completed,
            nonce: "dispatch-nonce", stopRequestID: "dispatch-stop", expectedGeneration: generation) != nil)
        worker.callback?(validBytes); worker.callback?(nil); worker.clock.advance(to: 4)
        assert(worker.original.stops == 1 && worker.reloads == 2 && worker.observationPublications == 1 && !worker.awaitingObservation)

        // An ended/expired host operation rejects even a valid original reply.
        // The actual plugin's existing 25-second deadline closes isCurrent.
        let ended = StopDispatchFixture(original); ended.begin(); ended.clock.advance(to: 2)
        ended.current = false; ended.callback?(validBytes)
        assert(ended.original.stops == 1 && ended.reloads == 1 && ended.observation == nil)
        ended.assertNoScopedProof()

        var wrongNonce = valid; wrongNonce["observationNonce"] = "old-nonce"
        var wrongOwnerReport = terminalReport; wrongOwnerReport["identity"] = successor
        var reloadReport = terminalReport; reloadReport["lifecycle"] = "reloadAccepted"; reloadReport["runtimeStopped"] = false
        var failedReport = terminalReport; failedReport["cleanupError"] = "Close failed"
        var incompleteReport = terminalReport; incompleteReport["tailscaleDirectoryScope"] = "{}"; incompleteReport["tailscaleStoreScope"] = "{}"
        var wrongRequest = terminalReport; wrongRequest["operationRequestID"] = "old-stop"
        var wrongTransition = terminalReport; wrongTransition["generation"] = 3
        var wrongSource = terminalReport; wrongSource["stopSourceGeneration"] = 2; wrongSource["generation"] = 3
        // Invalid/non-terminal input does not consume the original terminal
        // slot. A matching terminal with error/Unknown remains write-once and
        // cannot be rewritten into a success by a later duplicate.
        let invalidReplies: [(Data, Bool)] = [(Data("not JSON".utf8), true), (try raw(wrongNonce), true),
            (try raw(["observationNonce": "dispatch-nonce"]), true),
            (try raw(["observationNonce": "dispatch-nonce", "report": wrongOwnerReport]), true),
            (try raw(["observationNonce": "dispatch-nonce", "report": reloadReport]), true),
            (try raw(["observationNonce": "dispatch-nonce", "report": wrongRequest]), true),
            (try raw(["observationNonce": "dispatch-nonce", "report": wrongTransition]), true),
            (try raw(["observationNonce": "dispatch-nonce", "report": wrongSource]), true),
            (try raw(["observationNonce": "dispatch-nonce", "report": failedReport]), false),
            (try raw(["observationNonce": "dispatch-nonce", "report": incompleteReport]), false)]
        for (reply, mayAcceptOriginalTerminal) in invalidReplies {
            let fixture = StopDispatchFixture(original); fixture.begin(); fixture.callback?(reply)
            assert(fixture.original.stops == 1 && fixture.failures == 0)
            fixture.assertNoScopedProof()
            fixture.callback?(validBytes); fixture.clock.advance(to: 3)
            assert(fixture.original.stops == 1 && fixture.reloads == 2)
            if mayAcceptOriginalTerminal {
                assert(fixture.observationPublications == 2)
                assert(vpnRetirementEvidence(profileIdentity: original, expectedIdentity: original, observation: fixture.observation!,
                    nonce: "dispatch-nonce", stopRequestID: "dispatch-stop", expectedGeneration: 1) != nil)
                assert(vpnDirectoryRetirementEvidence(profileIdentity: original, expectedIdentity: original, observation: fixture.observation!,
                    nonce: "dispatch-nonce", stopRequestID: "dispatch-stop", expectedGeneration: 1) != nil)
            } else {
                assert(fixture.observationPublications == 1)
                fixture.assertNoScopedProof()
            }
        }

        // Re-loading the manager is mandatory even for timeout/valid evidence.
        // A successor is never stopped using the predecessor's dispatch state.
        var changedStart = original; changedStart["requestID"] = "start-b"
        var changedDigest = original; changedDigest["configDigest"] = String(repeating: "b", count: 64)
        for changedOwner in [successor, changedStart, changedDigest] {
            for replyFirst in [false, true] {
                let replaced = StopDispatchFixture(original); replaced.begin(); replaced.selected = StopManager(changedOwner)
                if replyFirst { replaced.callback?(validBytes) } else { replaced.clock.advance(to: 2) }
                assert(replaced.original.stops == 0 && replaced.selected.stops == 0 && replaced.failures == 1)
                replaced.callback?(validBytes); replaced.clock.advance(to: 3)
                assert(replaced.reloads == 1 && replaced.failures == 1)
            }
        }
        let pendingReload = StopDispatchFixture(original); pendingReload.automaticReload = false; pendingReload.begin()
        pendingReload.clock.advance(to: 2); pendingReload.selected = StopManager(successor)
        pendingReload.reloadCallbacks[0](.success(pendingReload.selected))
        assert(pendingReload.original.stops == 0 && pendingReload.selected.stops == 0 && pendingReload.failures == 1)
        let superseded = StopDispatchFixture(original); superseded.automaticReload = false; superseded.begin()
        superseded.clock.advance(to: 2); superseded.current = false
        superseded.reloadCallbacks[0](.success(superseded.original)); superseded.callback?(validBytes)
        assert(superseded.original.stops == 0 && superseded.failures == 0); superseded.assertNoScopedProof()
        // A manager successor after fallback also blocks terminal publication.
        let changedAfterDispatch = StopDispatchFixture(original); changedAfterDispatch.begin()
        changedAfterDispatch.clock.advance(to: 2); changedAfterDispatch.selected = StopManager(successor)
        changedAfterDispatch.callback?(validBytes)
        assert(changedAfterDispatch.original.stops == 1 && changedAfterDispatch.selected.stops == 0)
        assert(changedAfterDispatch.failures == 1 && changedAfterDispatch.observationPublications == 0)
        changedAfterDispatch.assertNoScopedProof()
        changedAfterDispatch.selected = changedAfterDispatch.original; changedAfterDispatch.callback?(validBytes)
        assert(changedAfterDispatch.observationPublications == 0 && changedAfterDispatch.reloads == 2)
        let duplicateReload = StopDispatchFixture(original); duplicateReload.automaticReload = false; duplicateReload.begin()
        duplicateReload.clock.advance(to: 2)
        duplicateReload.reloadCallbacks[0](.success(duplicateReload.original))
        duplicateReload.reloadCallbacks[0](.success(duplicateReload.original))
        assert(duplicateReload.original.stops == 1)
        duplicateReload.callback?(validBytes); duplicateReload.callback?(validBytes)
        assert(duplicateReload.reloadCallbacks.count == 2)
        duplicateReload.reloadCallbacks[1](.success(duplicateReload.original))
        duplicateReload.reloadCallbacks[1](.success(duplicateReload.original))
        duplicateReload.reloadCallbacks[1](.success(StopManager(successor)))
        duplicateReload.clock.advance(to: 3)
        assert(duplicateReload.original.stops == 1 && duplicateReload.failures == 0 && duplicateReload.reloads == 2)
        assert(duplicateReload.observationPublications == 1)
        let endedWhileReading = StopDispatchFixture(original); endedWhileReading.automaticReload = false; endedWhileReading.begin()
        endedWhileReading.clock.advance(to: 2); endedWhileReading.reloadCallbacks[0](.success(endedWhileReading.original))
        endedWhileReading.callback?(validBytes); endedWhileReading.current = false
        endedWhileReading.reloadCallbacks[1](.success(endedWhileReading.original))
        assert(endedWhileReading.original.stops == 1 && endedWhileReading.observationPublications == 0)
        endedWhileReading.assertNoScopedProof()
        let observationFailure = StopDispatchFixture(original); observationFailure.observationThrows = true; observationFailure.begin()
        observationFailure.clock.advance(to: 3)
        assert(observationFailure.original.stops == 1 && observationFailure.reloads == 1)
        observationFailure.assertNoScopedProof()
        let missingIdentity = StopDispatchFixture([:]); missingIdentity.begin(); missingIdentity.clock.advance(to: 2)
        assert(missingIdentity.original.stops == 0 && missingIdentity.failures == 1)
        let reloadFailure = StopDispatchFixture(original); reloadFailure.automaticReload = false; reloadFailure.begin()
        reloadFailure.clock.advance(to: 2)
        reloadFailure.reloadCallbacks[0](.failure(NSError(domain: "inert-reload", code: 1)))
        reloadFailure.reloadCallbacks[0](.success(reloadFailure.original))
        assert(reloadFailure.original.stops == 0 && reloadFailure.failures == 1)
        reloadFailure.assertNoScopedProof()
    }

    // Inert protojson shared by the existing decoder matrix and lifecycle fixtures.
    // It is not libbox execution, source/carrier provenance or a runtime receipt.
    static func runtimeReadyFixture(digest: String) -> [String: Any] {
        let methods = ["GetRuntimeCapabilities", "PlanRuntimeConfig", "ApplyRuntimeConfig",
            "GetRuntimeConfigStatus", "RetryRuntimePersistence", "AcknowledgeRuntimePersistence"]
        let protocolField: [String: Any] = ["effective_path": "runtime.protocol",
            "variant": "polaris-daily-runtime-v1", "adapter_version": "1",
            "platform_build": "ios/arm64", "conditions": methods]
        let identity: [String: Any] = ["incarnation": "original-instance",
            "applied_revision": "1", "effective_digest": digest]
        return ["contract_version": 1, "connected_hot_enabled": true,
            "implementation_manifest_digest": digest, "active": identity, "fields": [protocolField]]
    }

    // The one preflight rebind: only the exact pending start, before
    // activation, once, keeping session and request and the recovery fields.
    static func preflightRebindCases() throws {
        let digest = { (fill: Character) in String(repeating: fill, count: 64) }
        let profile = TunnelIdentity(sessionID: "anchor-session", requestID: "anchor-start", configDigest: digest("0"))
        let old = TunnelIdentity(sessionID: "rebind-session", requestID: "rebind-start", configDigest: digest("1"))
        let next = TunnelIdentity(sessionID: old.sessionID, requestID: old.requestID, configDigest: digest("2"))
        func decode(_ run: TunnelIdentity, extra: [String: Any] = [:]) throws -> TunnelStartIntentRecord {
            let values = { (identity: TunnelIdentity) -> [String: Any] in identity.fields }
            var record = vpnRunIntent(profile: values(profile), run: values(run))
            record.merge(extra) { _, new in new }
            return try JSONDecoder().decode(TunnelStartIntentRecord.self, from: JSONSerialization.data(withJSONObject: record))
        }
        let rewritten = try decode(next)
        assert(rewritten.authorizesRebind(profile: profile, from: old, to: next))
        let unwritten = try decode(old).authorizesRebind(profile: profile, from: old, to: next)
        assert(!unwritten, "the host has not rewritten the run")
        let otherSession = TunnelIdentity(sessionID: "other-session", requestID: old.requestID, configDigest: next.configDigest)
        let otherSessionAuthorized = try decode(otherSession).authorizesRebind(profile: profile, from: old, to: otherSession)
        assert(!otherSessionAuthorized)
        assert(!rewritten.authorizesRebind(profile: profile, from: next, to: next), "the digest must change")
        let recovery = try decode(next, extra: ["predecessorReportDigest": digest("d")])
        assert(recovery.predecessorReportDigest == digest("d") && recovery.authorizesRebind(profile: profile, from: old, to: next))

        var published: [TunnelReport] = []
        let publish = { (report: TunnelReport) in published.append(report) }
        let lifecycle = TunnelLifecycle()
        let token = try lifecycle.start(old)
        let stranger = TunnelIdentity(sessionID: old.sessionID, requestID: old.requestID, configDigest: digest("3"))
        let strangerRebound = try lifecycle.rebind(token, from: stranger, to: next, publish: publish)
        assert(!strangerRebound, "old identity differs")
        let staleRebound = try lifecycle.rebind(token + 1, from: old, to: next, publish: publish)
        assert(!staleRebound, "another generation")
        let moved = TunnelIdentity(sessionID: old.sessionID, requestID: "another-start", configDigest: next.configDigest)
        let movedRebound = try lifecycle.rebind(token, from: old, to: moved, publish: publish)
        assert(!movedRebound, "request identity changes")
        assert(published.isEmpty && lifecycle.report().identity == old)

        let rebound = try lifecycle.rebind(token, from: old, to: next, publish: publish)
        assert(rebound)
        let report = lifecycle.report()
        assert(report.identity == next && report.generation == token && report.lifecycle == "starting")
        assert(report.identity?.sessionID == old.sessionID && report.identity?.requestID == old.requestID)
        assert(report.operationRequestID == old.requestID)
        assert(published.count == 1 && published[0].identity == next, "the rebound report is published first")
        let third = TunnelIdentity(sessionID: old.sessionID, requestID: old.requestID, configDigest: digest("4"))
        let secondRebound = try lifecycle.rebind(token, from: next, to: third, publish: publish)
        assert(!secondRebound, "a second rebind is refused")
        assert(lifecycle.report().identity == next && published.count == 1)

        // Activation has begun: runtime admission is bound, then ready.
        let activated = TunnelLifecycle()
        let started = try activated.start(old)
        try admitRuntimeFixture(activated, generation: started)
        let admittedRebound = try activated.rebind(started, from: old, to: next, publish: publish)
        assert(!admittedRebound, "activation has begun")
        assert(activated.complete(started, phase: "running", stopped: false))
        let runningRebound = try activated.rebind(started, from: old, to: next, publish: publish)
        assert(!runningRebound, "a running start is never rebound")
        assert(activated.report().identity == old)

        // A failed publication keeps the old identity and spends the one rebind.
        let failing = TunnelLifecycle()
        let failed = try failing.start(old)
        do {
            _ = try failing.rebind(failed, from: old, to: next) { _ in throw NSError(domain: "LifecycleTestFixture", code: 2) }
            assertionFailure("A failed report publication rebound the start")
        } catch {}
        assert(failing.report().identity == old)
        let retriedRebound = try failing.rebind(failed, from: old, to: next, publish: publish)
        assert(!retriedRebound)
    }

    static func admitRuntimeFixture(_ lifecycle: TunnelLifecycle, generation: UInt64) throws {
        let data = try JSONSerialization.data(withJSONObject:
            runtimeReadyFixture(digest: String(repeating: "a", count: 64)), options: [.sortedKeys])
        let admission = try TunnelRuntimeAdmission.decode(String(decoding: data, as: UTF8.self), platform: "ios/arm64")
        assert(lifecycle.admitRuntimeProtocol(generation, admission: admission))
    }

    // Actual production decoder and generation-bound lifecycle admission with
    // inert protojson. No libbox, NE, provider startup or carrier success is proved.
    static func runtimeProtocolAdmissionCases() throws {
        let digest = String(repeating: "a", count: 64)
        let ready = runtimeReadyFixture(digest: digest)
        let protocolField = (ready["fields"] as! [[String: Any]])[0]
        let methods = protocolField["conditions"] as! [String]
        let identity = ready["active"] as! [String: Any]
        func decode(_ value: [String: Any]) throws -> TunnelRuntimeAdmission {
            let data = try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])
            guard let text = String(data: data, encoding: .utf8) else {
                throw NSError(domain: "LifecycleTestFixture", code: 1)
            }
            return try TunnelRuntimeAdmission.decode(text, platform: "ios/arm64")
        }
        func rejected(_ value: [String: Any]) {
            do { _ = try decode(value); assertionFailure("Invalid runtime admission accepted") } catch {}
        }
        func reason(_ code: String, _ path: String = "runtime") -> [String: Any] {
            ["effective_path": "runtime.instance", "variant": code, "conditions": [path]]
        }
        let admitted = try decode(ready)
        assert(admitted.identity?.incarnation == "original-instance")
        assert(admitted.manifestDigest == digest && admitted.controlRevision == "0")
        assert(admitted.unsupportedPaths.isEmpty)

        // A decoded admission is necessary but cannot cross a lifecycle generation,
        // Stop or quarantine. Each reload must admit again before ready publication.
        let lifecycle = TunnelLifecycle()
        let owner = TunnelIdentity(sessionID: "admission-session", requestID: "admission-start", configDigest: digest)
        let initial = try lifecycle.start(owner)
        let cohort = "original start cohort"
        assert(!lifecycle.retainManagedColdStoreCohort(cohort, identity: owner, token: initial))
        assert(!lifecycle.complete(initial, phase: "running", stopped: false))
        assert(!lifecycle.admitRuntimeProtocol(initial + 1, admission: admitted))
        assert(!lifecycle.complete(initial, phase: "running", stopped: false))
        assert(lifecycle.admitRuntimeProtocol(initial, admission: admitted))
        assert(!lifecycle.retainManagedColdStoreCohort(cohort, identity: owner, token: initial + 1))
        assert(lifecycle.retainManagedColdStoreCohort(cohort, identity: owner, token: initial))
        assert(!lifecycle.retainManagedColdStoreCohort("replacement cohort", identity: owner, token: initial))
        assert(lifecycle.complete(initial, phase: "running", stopped: false))
        assert(lifecycle.report().managedColdStoreCohort == cohort)
        let boot = """
            {"savedDigest":"\(digest)","targetsDigest":"\(digest)","targets":{"opaque-node":"tag"},"blocksExit":false,
             "apiPort":9001,"probePort":9002,"probePoolPorts":[9003,9004]}
            """
        let bootMeasurement = TunnelMeasurementCapture.decode(boot)
        assert(bootMeasurement?.probePoolPorts == [9003, 9004])
        assert(bootMeasurement?.binding?.targets == ["opaque-node": "tag"])
        assert(bootMeasurement?.binding?.blocksExit == false)
        let legacyBoot = """
            {"savedDigest":"\(digest)","targets":{"opaque-node":"tag"},"apiPort":9001,"probePort":9002}
            """
        let legacyMeasurement = TunnelMeasurementCapture.decode(legacyBoot)
        assert(legacyMeasurement?.targets == ["opaque-node": "tag"] && legacyMeasurement?.binding == nil &&
            legacyMeasurement?.networkCanary == nil && legacyMeasurement?.probePoolPorts == nil)
        let reloadedGraph = """
            {"services":[{"type":"api","listen":"127.0.0.1","listen_port":9011,"secret":"hidden"}],
             "inbounds":[{"type":"tun","tag":"tun-in"},{"type":"http","tag":"probe-proxy-in",
              "listen":"127.0.0.1","listen_port":9012,"users":[{"password":"hidden"}]}],
             "outbounds":[{"type":"selector","tag":"proxy-selector","default":"direct"},
               {"type":"vless","tag":"new-tag","server":"original.test"}],
             "route":{"rules":[{"inbound":"probe-proxy-in","action":"route","outbound":"proxy-selector"}]},
             "endpoints":[{"type":"tailscale","tag":"tailnet"}]}
            """
        let hotMeasurement = TunnelHotMeasurement.decode(reloadedGraph)
        assert(hotMeasurement?.apiPort == 9011 && hotMeasurement?.probePort == 9012)
        assert(hotMeasurement?.probePoolPorts == nil)
        func pooled(_ entries: [(tag: String, type: String, listen: String, port: Int)]) -> [UInt16]? {
            let inbounds = entries.map {
                "{\"type\":\"\($0.type)\",\"tag\":\"\($0.tag)\",\"listen\":\"\($0.listen)\",\"listen_port\":\($0.port)},"
            }.joined()
            let graph = reloadedGraph.replacingOccurrences(of: "\"inbounds\":[", with: "\"inbounds\":[" + inbounds)
            return TunnelHotMeasurement.decode(graph)?.probePoolPorts
        }
        let local = "127.0.0.1"
        assert(pooled([("probe-in-1", "http", local, 9014), ("probe-in-0", "http", local, 9013)]) == [9013, 9014])
        let tenSlots = (0..<11).map { (tag: "probe-in-\($0)", type: "http", listen: local, port: 9020 + $0) }
        assert(pooled(tenSlots.reversed()) == (9020...9030).map { UInt16($0) })
        assert(pooled([("probe-in-0", "http", "0.0.0.0", 9013), ("probe-in-1", "http", local, 9014)]) == nil)
        assert(pooled([("probe-in-0", "mixed", local, 9013), ("probe-in-1", "http", local, 9014)]) == nil)
        assert(pooled([("probe-in-0", "http", local, 9013), ("probe-in-1", "http", local, 9013)]) == nil)
        assert(pooled([("probe-in-0", "http", local, 9012)]) == nil)
        assert(pooled([("probe-in-0", "http", local, 0)]) == nil)
        assert(TunnelObservedCanary.fromActiveGraph(Data(reloadedGraph.utf8)) == nil)
        let activeCanaryGraph = """
            {"inbounds":[{"type":"direct","tag":"np-probe-in","listen":"127.0.0.1","listen_port":9123,"network":"udp"}],
             "route":{"rules":[{"inbound":"np-probe-in","action":"hijack-dns"}]},
             "dns":{"rules":[
               {"inbound":"np-probe-in","domain":"p0.np-canary.polaris.invalid","query_type":"A","wifi_ssid":["Lab","Café"],
                "action":"predefined","rcode":"NOERROR","answer":"p0.np-canary.polaris.invalid.\\t3600\\tIN\\tA\\t127.0.0.1"},
               {"inbound":"np-probe-in","domain":"p0.np-canary.polaris.invalid","query_type":"A","action":"predefined","rcode":"SERVFAIL"},
               {"inbound":"np-probe-in","action":"predefined","rcode":"REFUSED"}]}}
            """
        let expectedBytes: [UInt8] = [5, 67, 97, 102, 195, 169, 3, 76, 97, 98, 0]
        let expectedConditions = SHA256.hash(data: Data(expectedBytes))
            .map { String(format: "%02x", $0) }.joined()
        let activeCanary = TunnelObservedCanary.fromActiveGraph(Data(activeCanaryGraph.utf8))
        assert(activeCanary?.port == 9123 && activeCanary?.conditionsDigest == expectedConditions)
        for invalidGraph in [activeCanaryGraph.replacingOccurrences(of: "9123", with: "0"),
            activeCanaryGraph.replacingOccurrences(of: "p0.np-canary", with: "p1.np-canary"),
            activeCanaryGraph.replacingOccurrences(of: "REFUSED", with: "NXDOMAIN")] {
            assert(TunnelObservedCanary.fromActiveGraph(Data(invalidGraph.utf8)) == nil)
        }
        let fingerprint = hotMeasurement?.bindingFingerprint
        assert(fingerprint != nil)
        let switched = reloadedGraph.replacingOccurrences(of: "\"default\":\"direct\"", with: "\"default\":\"new-tag\"")
        assert(TunnelHotMeasurement.decode(switched)?.bindingFingerprint == fingerprint)
        let alteredNode = reloadedGraph.replacingOccurrences(of: "original.test", with: "replacement.test")
        assert(TunnelHotMeasurement.decode(alteredNode)?.bindingFingerprint != fingerprint)
        let alteredProbe = reloadedGraph.replacingOccurrences(of: "\"outbound\":\"proxy-selector\"", with: "\"outbound\":\"direct\"")
        assert(TunnelHotMeasurement.decode(alteredProbe)?.bindingFingerprint != fingerprint)
        assert(TunnelHotMeasurement.decode(reloadedGraph.replacingOccurrences(of: "127.0.0.1", with: "0.0.0.0")) == nil)
        assert(TunnelHotMeasurement.decode(reloadedGraph.replacingOccurrences(of: "probe-proxy-in", with: "mixed-in")) == nil)
        let compactGraph = #"{"inbounds":[{"type":"http","tag":"probe-proxy-in","listen":"127.0.0.1","listen_port":9012}],"outbounds":[{"type":"direct","tag":"direct"}],"route":{"rules":[{"inbound":"probe-proxy-in","outbound":"direct"}]},"services":[{"type":"api","listen":"127.0.0.1","listen_port":9011,"secret":"quoted \"words\" and spaces"}]}"#
        let prettyGraph = compactGraph.replacingOccurrences(of: #",""#, with: ",\n  \"")
        let effectiveDigest = SHA256.hash(data: Data(compactGraph.utf8))
            .map { String(format: "%02x", $0) }.joined()
        assert(TunnelHotMeasurement.attestedBoot(prettyGraph, effectiveDigest: effectiveDigest)?.bindingFingerprint != nil)
        assert(TunnelHotMeasurement.attestedBoot(prettyGraph, effectiveDigest: digest) == nil)
        let largeGraph = compactGraph + String(repeating: " ", count: TunnelMeasurementCapture.maximumBytes)
        let largeMeasurement = TunnelHotMeasurement.decode(largeGraph)
        assert(largeMeasurement?.apiPort == 9011 && largeMeasurement?.probePort == 9012)
        assert(largeMeasurement?.bindingFingerprint == nil)

        let reloaded = try lifecycle.reload()
        assert(lifecycle.report().managedColdStoreCohort == nil)
        assert(!lifecycle.complete(reloaded, phase: "running", stopped: false))
        assert(!lifecycle.admitRuntimeProtocol(initial, admission: admitted))
        assert(!lifecycle.complete(reloaded, phase: "running", stopped: false))
        assert(lifecycle.admitRuntimeProtocol(reloaded, admission: admitted))
        assert(lifecycle.complete(reloaded, phase: "running", stopped: false))
        let stopping = lifecycle.stop()!
        assert(!lifecycle.admitRuntimeProtocol(reloaded, admission: admitted))
        assert(!lifecycle.admitRuntimeProtocol(stopping, admission: admitted))
        assert(!lifecycle.complete(stopping, phase: "running", stopped: false))
        assert(lifecycle.complete(stopping, phase: "stopped", stopped: true))
        assert(!lifecycle.admitRuntimeProtocol(stopping, admission: admitted))
        let restarted = try lifecycle.start(owner)
        assert(!lifecycle.complete(restarted, phase: "running", stopped: false))
        assert(lifecycle.admitRuntimeProtocol(restarted, admission: admitted))
        assert(lifecycle.timeout(restarted, "inert admission quarantine fixture"))
        assert(!lifecycle.admitRuntimeProtocol(restarted, admission: admitted))
        assert(!lifecycle.complete(restarted, phase: "running", stopped: false))
        var bad = ready; bad["fields"] = []; rejected(bad)
        bad = ready; bad["contract_version"] = 2; rejected(bad)
        bad = ready; bad["fields"] = [protocolField, protocolField]; rejected(bad)
        for (key, value) in [("variant", "upstream"), ("adapter_version", "2"),
                             ("platform_build", "linux/arm64"), ("update_class", "IN_PLACE")] {
            var field = protocolField; field[key] = value
            bad = ready; bad["fields"] = [field]; rejected(bad)
        }
        for conditions in [Array(methods.reversed()), Array(methods.dropLast())] {
            var field = protocolField; field["conditions"] = conditions
            bad = ready; bad["fields"] = [field]; rejected(bad)
        }
        for value in ["", String(repeating: "a", count: 63), String(repeating: "g", count: 64),
                      String(repeating: "A", count: 64)] {
            bad = ready; bad["implementation_manifest_digest"] = value; rejected(bad)
        }
        for value in ["9007199254740993", "18446744073709551615"] {
            var active = identity; active["applied_revision"] = value
            var document = ready; document["active"] = active; document["control_revision"] = value
            let result = try decode(document)
            assert(result.controlRevision == value && result.identity?.appliedRevision == value)
        }
        let invalidIntegers: [Any] = ["18446744073709551616", "01", "-1", "1.0", "1e3", 1, 1.0]
        for value in invalidIntegers {
            bad = ready; bad["control_revision"] = value; rejected(bad)
            var active = identity; active["applied_revision"] = value
            bad = ready; bad["active"] = active; rejected(bad)
        }
        bad = ready; bad.removeValue(forKey: "active"); rejected(bad)
        for (key, value) in [("incarnation", ""), ("applied_revision", "0"), ("effective_digest", "")] {
            var active = identity; active[key] = value
            bad = ready; bad["active"] = active; rejected(bad)
        }
        bad = ready; bad["connected_hot_enabled"] = "true"; rejected(bad)
        bad = ready; bad["connected_hot_enabled"] = false; rejected(bad)
        bad = ready; bad.removeValue(forKey: "connected_hot_enabled"); rejected(bad)
        var unsupported = ready
        unsupported.removeValue(forKey: "active"); unsupported.removeValue(forKey: "connected_hot_enabled")
        let pending = reason("PENDING_ADAPTER", "services")
        let started = reason("RUNTIME_STARTED_UNSUPPORTED")
        unsupported["fields"] = [protocolField, pending]; rejected(unsupported)
        unsupported["fields"] = [protocolField, started]; rejected(unsupported)
        unsupported["fields"] = [protocolField, started, pending]
        let legacy = try decode(unsupported)
        assert(legacy.identity == nil && legacy.unsupportedPaths == ["services"])
        bad = unsupported; bad["active"] = identity; rejected(bad)
        bad = unsupported; bad["connected_hot_enabled"] = true; rejected(bad)
        bad = unsupported; bad["fields"] = [protocolField, started, pending, started]; rejected(bad)
        for code in ["RUNTIME_STARTING", "RUNTIME_STOPPED", "RUNTIME_GRAPH_UNAVAILABLE",
                     "INITIAL_CONFIG_ENCODING_FAILED", "INVALID_ACTIVE_SNAPSHOT", "UNKNOWN_REASON"] {
            bad = ready; bad["fields"] = [protocolField, reason(code)]; rejected(bad)
            bad = unsupported; bad["fields"] = [protocolField, started, pending, reason(code)]; rejected(bad)
        }
        bad = ready; bad["fields"] = [protocolField, pending]; rejected(bad)
        var warning = ready
        warning["fields"] = [protocolField, reason("OWNER_PERSISTENCE_UNBOUND", "runtime.persistence"),
            ["effective_path": "runtime.build", "variant": "with_naive_outbound", "conditions": ["state=unknown"]]]
        let warningResult = try decode(warning)
        assert(warningResult.identity?.incarnation == "original-instance")
        bad = ready; bad["fields"] = [protocolField, reason("OWNER_PERSISTENCE_UNBOUND", "wrong.path")]; rejected(bad)
        print("iOS runtime protocol decoder cases passed: six RPCs, exact uint64, ready identity, unsupported lifecycle, warnings")
    }

    // Validator/options coverage only; does not execute provider startup or IPC.
    static func managedBootstrapCases() {
        let identity: [String: Any] = ["sessionID": "s", "requestID": "r", "configDigest": String(repeating: "a", count: 64)]
        let source = String(repeating: "b", count: 40)
        let capability: [String: Any] = ["contractVersion": "polaris-ts-directory-capability-v1",
            "sourceABI": "polaris-g4-directory-v1", "sourceIdentity": source,
            "managedRoot": "/group/polaris/tailscale-g4-v1", "logicalRoot": "/group/polaris/tailscale",
            "ownerNonce": String(repeating: "c", count: 32), "participating": true]
        let observation: [String: Any] = ["contractVersion": "polaris-ios-g4-bootstrap-v1", "identity": identity,
            "extensionGeneration": 1, "observationNonce": "fresh", "capability": capability]
        func proof(_ candidate: [String: Any], nonce: String = "fresh") -> [String: Any]? {
            vpnManagedBootstrapCapability(observation: candidate, expectedIdentity: identity,
                nonce: nonce, expectedSource: source, root: "/group/polaris")
        }
        assert(proof(observation) != nil)
        let files = FileManager.default
        let container = URL(fileURLWithPath: "/var/tmp", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try! files.createDirectory(at: container, withIntermediateDirectories: false)
        defer { try? files.removeItem(at: container) }
        let missing = try! vpnAppGroupStorageDirectory(in: container, create: false)
        assert(!files.fileExists(atPath: missing.path))
        assert(vpnLibboxCommandBasePath(missing) == missing.path)
        let storage = try! vpnAppGroupStorageDirectory(in: container, create: true)
        let canonicalRoot = storage.path
        assert(storage == missing)
        assert(canonicalRoot.hasPrefix("/private/var/"))
        assert(vpnLibboxCommandBasePath(storage) == container.appendingPathComponent("polaris").path)
        let descriptor = open(canonicalRoot, O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW_ANY)
        assert(descriptor >= 0)
        close(descriptor)
        var canonicalCapability = capability
        canonicalCapability["managedRoot"] = canonicalRoot + "/tailscale-g4-v1"
        canonicalCapability["logicalRoot"] = canonicalRoot + "/tailscale"
        var canonicalObservation = observation; canonicalObservation["capability"] = canonicalCapability
        assert(vpnManagedBootstrapCapability(observation: canonicalObservation, expectedIdentity: identity,
            nonce: "fresh", expectedSource: source, root: canonicalRoot) != nil)
        assert(vpnManagedBootstrapCapability(observation: canonicalObservation, expectedIdentity: identity,
            nonce: "fresh", expectedSource: source, root: canonicalRoot + "/.") == nil)
        try! files.removeItem(at: storage)
        try! files.createSymbolicLink(at: storage, withDestinationURL: container)
        assert((try? vpnAppGroupStorageDirectory(in: container, create: true)) == nil)
        assert(proof(observation, nonce: "old") == nil)
        var zeroGeneration = observation; zeroGeneration["extensionGeneration"] = 0
        assert(proof(zeroGeneration) == nil)
        var missingCapability = observation; missingCapability.removeValue(forKey: "capability")
        assert(proof(missingCapability) == nil)
        for (field, replacement) in [("sourceABI", "legacy"), ("sourceIdentity", String(repeating: "d", count: 40)),
                                     ("ownerNonce", ""), ("managedRoot", "/other/tailscale-g4-v1"),
                                     ("logicalRoot", "/other/tailscale")] {
            var bad = observation; var inner = capability; inner[field] = replacement; bad["capability"] = inner
            assert(proof(bad) == nil)
        }
        var bad = observation; var inner = capability; inner["participating"] = false; bad["capability"] = inner
        assert(proof(bad) == nil)
        bad = observation; var wrongOwner = identity; wrongOwner["sessionID"] = "other"; bad["identity"] = wrongOwner
        assert(proof(bad) == nil)
        let configuredDigest = String(repeating: "d", count: 64)
        let managed = vpnStartOptions(sessionID: "s", requestID: "r", configDigest: configuredDigest,
                                      config: "secret target config", managed: true)
        assert(managed["configContent"] == nil)
        assert(managed["configDigest"] as? String == configuredDigest && managed.count == 4)
        assert(managed["directoryBootstrapVersion"] as? String == "polaris-ios-g4-bootstrap-v1")
        let legacy = vpnStartOptions(sessionID: "s", requestID: "r", configDigest: configuredDigest,
                                     config: "legacy config", managed: false)
        assert(legacy["configContent"] as? String == "legacy config")
        assert(legacy["directoryBootstrapVersion"] == nil)
    }

}
