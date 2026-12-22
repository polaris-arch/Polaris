import Foundation

/// Exercise the exact shared observer used by the formal App and the probe.
@main
struct SceneNotificationsTests {
    @MainActor static func main() {
        let center = NotificationCenter()
        let owner = SceneNotifications(center: center)
        let a = NSObject(), b = NSObject()
        let active = Notification.Name("fixture-active")
        let inactive = Notification.Name("fixture-inactive")
        var delivered: [Notification.Name] = []

        owner.observe(a, names: [active, inactive]) { delivered.append($0) }
        owner.observe(a, names: [active, inactive]) { _ in preconditionFailure("duplicate registration") }
        center.post(name: active, object: b)
        precondition(delivered.isEmpty)
        center.post(name: active, object: a)
        center.post(name: inactive, object: a)
        precondition(delivered == [active, inactive])

        owner.observe(b, names: [active]) { delivered.append($0) }
        center.post(name: active, object: a)
        center.post(name: active, object: b)
        precondition(delivered == [active, inactive, active])

        owner.observe(a, names: [inactive]) { delivered.append($0) }
        center.post(name: active, object: a)
        center.post(name: inactive, object: a)
        precondition(delivered == [active, inactive, active, inactive])
        owner.observe(nil, names: []) { _ in preconditionFailure("unbound receipt") }
        center.post(name: inactive, object: a)
        precondition(owner.scene == nil && delivered == [active, inactive, active, inactive])
        print("PASS exact scene observer: foreign, displaced, repeated-scene rebinding, duplicate and detached receipts")
    }
}
