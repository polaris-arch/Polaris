// The driver substitutes the current AppIntent producer and UIKit receiver bodies.
import Foundation

@MainActor
final class Reply {
    var result: ((Bool) -> Void)?
    var transferred: Reply { self }
    static let booleanResult: (Reply, Bool) -> Void = { reply, value in reply.result?(value) }
}

@MainActor
final class NativeFixture {
    let id: UInt64 = 41
    var canInteractWithApp = false
    var readyFrame = false
    private(set) var quickConnectFrameRetry = false
    private(set) var destinations = [Int]()
    private(set) var launches = 0
    private var completion: ((Bool) -> Void)?

    static func produce(connect: Bool, reason: String) {
        __POLARIS_PRODUCER__
    }

    func deliverQuickConnect(allowFrameRetry: Bool = true) {
        __POLARIS_CONSUMER__
    }

    func presentFrame() {
        if quickConnectFrameRetry, canInteractWithApp, readyFrame {
            deliverQuickConnect(allowFrameRetry: false)
        }
    }

    func selectDestination(_ index: Int) { destinations.append(index) }

    func polaris_ios_quick_connect(_ attachment: UInt64, _ reply: Reply,
                                  _ receive: @escaping (Reply, Bool) -> Void) {
        precondition(attachment == id && completion == nil)
        launches += 1
        completion = { receive(reply, $0) }
    }

    func reply(handled: Bool) {
        let complete = completion
        completion = nil
        precondition(complete != nil)
        complete?(handled)
    }
}

@MainActor
enum PolarisSceneDelegate {
    static weak var activeContent: NativeFixture?
}

@main
struct FixtureMain {
    @MainActor
    static func main() throws {
        let receiver = NativeFixture()
        if CommandLine.arguments.count > 1 {
            precondition(QuickConnectRequest.claim() == nil)
            return
        }

        // Opening without asking to connect keeps the slot empty.
        NativeFixture.produce(connect: false, reason: "opening only")
        // Check the actual producer's process-local slot independently of the receiver.
        precondition(QuickConnectRequest.claim() == nil)
        NativeFixture.produce(connect: true, reason: "superseded")
        NativeFixture.produce(connect: true, reason: "newest")
        precondition(QuickConnectRequest.claim()?.refusalReason == "newest")
        precondition(QuickConnectRequest.claim() == nil)
        QuickConnectRequest.complete(handled: true)

        PolarisSceneDelegate.activeContent = receiver
        NativeFixture.produce(connect: true, reason: "cold")
        receiver.readyFrame = true
        receiver.deliverQuickConnect()
        precondition(receiver.launches == 0)
        receiver.readyFrame = false
        receiver.deliverQuickConnect()
        receiver.canInteractWithApp = true
        receiver.deliverQuickConnect()
        precondition(receiver.launches == 0)
        receiver.readyFrame = true
        receiver.deliverQuickConnect()
        receiver.deliverQuickConnect()
        precondition(receiver.launches == 1 && receiver.destinations == [0])
        receiver.reply(handled: false)
        receiver.presentFrame()
        precondition(receiver.launches == 2)
        receiver.reply(handled: false)
        receiver.presentFrame()
        precondition(receiver.launches == 2)
        receiver.deliverQuickConnect()
        precondition(receiver.launches == 3)
        receiver.reply(handled: true)
        receiver.deliverQuickConnect()
        precondition(receiver.launches == 3)

        // Repeated hot requests during a start share one native dispatch.
        NativeFixture.produce(connect: true, reason: "hot")
        receiver.deliverQuickConnect()
        NativeFixture.produce(connect: true, reason: "next")
        receiver.deliverQuickConnect()
        precondition(receiver.launches == 4)
        receiver.reply(handled: true)
        receiver.deliverQuickConnect()
        precondition(receiver.launches == 4)

        // A newer scene may claim only after the previous scene receives a refusal.
        let replacement = NativeFixture()
        replacement.canInteractWithApp = true
        replacement.readyFrame = true
        NativeFixture.produce(connect: true, reason: "scene replaced during dispatch")
        receiver.deliverQuickConnect()
        PolarisSceneDelegate.activeContent = replacement
        replacement.deliverQuickConnect()
        precondition(replacement.launches == 0)
        receiver.reply(handled: false)
        precondition(replacement.launches == 1)
        replacement.reply(handled: true)

        NativeFixture.produce(connect: true, reason: "fresh-process check")
        let child = Process()
        child.executableURL = URL(fileURLWithPath: CommandLine.arguments[0])
        child.arguments = ["check-fresh-process"]
        try child.run()
        child.waitUntilExit()
        precondition(child.terminationReason == .exit && child.terminationStatus == 0)
        replacement.deliverQuickConnect()
        replacement.reply(handled: true)
        replacement.deliverQuickConnect()
        precondition(replacement.launches == 2)
        print("QuickConnect Foundation receipt passed.")
    }
}
