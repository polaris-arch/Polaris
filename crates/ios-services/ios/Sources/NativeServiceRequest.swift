import Foundation

private let nativeEventKey = CodingUserInfoKey(rawValue: "polarisNativeEvent")!

/// The Rust transport lends a reply and event recipient to each request.
/// Only this decoder can construct an event channel from the wire envelope.
struct NativeServiceRequest {
    let command: String
    let arguments: Data
    let reply: (Bool, String) -> Void
    let event: (UInt64, String) -> Void

    func parseArgs<T: Decodable>(_ type: T.Type) throws -> T {
        let decoder = JSONDecoder()
        decoder.userInfo[nativeEventKey] = event
        return try decoder.decode(type, from: arguments)
    }

    func resolve() {
        reply(true, "null")
    }

    func resolve(_ receipt: [String: Any]) {
        guard JSONSerialization.isValidJSONObject(receipt),
              let json = try? JSONSerialization.data(withJSONObject: receipt) else {
            // Rust distinguishes a malformed receipt from a service refusal.
            reply(true, "\"Failed to serialize payload\"")
            return
        }
        reply(true, String(decoding: json, as: UTF8.self))
    }

    func reject(_ message: String) {
        // This fixed dictionary of strings is always a JSON object.
        let json = (try? JSONEncoder().encode(["message": message]))
            ?? Data(#"{"message":"iOS service failed"}"#.utf8)
        reply(false, String(decoding: json, as: UTF8.self))
    }
}

struct NativeServiceChannel: Decodable {
    private let id: UInt64
    private let event: (UInt64, String) -> Void

    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        id = try container.decode(UInt64.self)
        guard let event = decoder.userInfo[nativeEventKey] as? (UInt64, String) -> Void else {
            throw DecodingError.dataCorruptedError(in: container, debugDescription: "Invalid iOS service event channel")
        }
        self.event = event
    }

    func send<T: Encodable>(_ payload: T) throws {
        event(id, String(decoding: try JSONEncoder().encode(payload), as: UTF8.self))
    }

    func wakeStatusReader() {
        event(id, "{}")
    }
}
