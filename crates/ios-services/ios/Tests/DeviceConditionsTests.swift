import Foundation

@main
struct DeviceConditionsTests {
    static func main() {
        let state = MeasurementDeviceState()
        assert(state.snapshot(powerSave: false)["appActive"] as? Bool == false)
        assert(state.snapshot(powerSave: false, appActive: true)["appActive"] as? Bool == true)
        assert(state.snapshot(powerSave: false, appActive: false)["appActive"] as? Bool == false)
        // Activity is fresh input, never retained from the previous active sample.
        assert(state.snapshot(powerSave: false)["appActive"] as? Bool == false)
        assert(state.snapshot(powerSave: false)["metered"] is NSNull)
        assert(state.snapshot(powerSave: false)["powerSave"] as? Bool == false)
        state.recordPath(metered: true, unsatisfied: false)
        assert(state.snapshot(powerSave: false)["metered"] as? Bool == true)
        state.recordPath(metered: false, unsatisfied: false)
        assert(state.snapshot(powerSave: true)["metered"] as? Bool == false)
        assert(state.snapshot(powerSave: true)["powerSave"] as? Bool == true)
        state.recordPath(metered: nil, unsatisfied: false, now: 0)
        assert(state.snapshot(powerSave: true)["metered"] is NSNull)
        assert(state.snapshot(powerSave: true)["powerSave"] as? Bool == true)
        assert(state.snapshot(powerSave: false, now: 10)["networkOffline"] == nil)
        state.recordPath(metered: nil, unsatisfied: true, now: 10)
        assert(state.snapshot(powerSave: false, now: 11)["networkOffline"] == nil)
        state.recordPath(metered: nil, unsatisfied: true, now: 11)
        assert(state.snapshot(powerSave: false, now: 11.5)["networkOffline"] as? Bool == true)
        state.recordPath(metered: nil, unsatisfied: false, now: 12)
        assert(state.snapshot(powerSave: false, now: 15)["networkOffline"] == nil)
        state.recordPath(metered: nil, unsatisfied: true, now: 15)
        state.recordPath(metered: false, unsatisfied: false, now: 16)
        assert(state.snapshot(powerSave: false, now: 18)["networkOffline"] == nil)
    }
}
