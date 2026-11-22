import XCTest
@testable import HomesteadClient

/// Secrets in memory, standing in for the Keychain.
final class MemoryStore: SecureStore, @unchecked Sendable {
    private var map: [String: String] = [:]
    private let lock = NSLock()
    func get(key: String) -> String? { lock.lock(); defer { lock.unlock() }; return map[key] }
    func set(key: String, value: String) { lock.lock(); map[key] = value; lock.unlock() }
    func remove(key: String) { lock.lock(); map[key] = nil; lock.unlock() }
}

final class HomesteadClientTests: XCTestCase {
    func testAddressesAreTidied() throws {
        XCTAssertEqual(try homesteadAddress(input: "ellis.example.com/#/"), "https://ellis.example.com")
        XCTAssertThrowsError(try homesteadAddress(input: ""))
    }

    func testStartsSignedOutAndKeepsChangesOffline() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString).path
        let h = try Homestead(
            config: AppConfig(clientId: "", clientName: "Chorely", redirectUri: "app.chorely:/oauth",
                              scopes: ["tasks:write"], dataDir: dir),
            secrets: MemoryStore())
        XCTAssertEqual(h.status(), .signedOut)
        _ = try h.create(collection: "tasks", json: #"{"title": "Feed the cat"}"#)
        XCTAssertEqual(try h.pendingChanges(), 1)
        XCTAssertEqual(try h.records(collection: "tasks").count, 1)
    }
}
