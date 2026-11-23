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
        XCTAssertEqual(try homesteadAddress(input: "http://ellis-homestead.local:8787/"), "http://ellis-homestead.local:8787")
        XCTAssertEqual(try homesteadAddress(input: "ellis-homestead.local:8787"), "http://ellis-homestead.local:8787")
        XCTAssertEqual(try homesteadAddress(input: "http://evil.local.attacker.com"), "https://evil.local.attacker.com")
        XCTAssertThrowsError(try homesteadAddress(input: ""))
    }

    func testStartsSignedOutAndKeepsChangesOffline() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString).path
        let schema = #"[{"name":"grocery_items","type_name":"grocery_item","fields":[{"name":"item","kind":"string","required":true}]}]"#
        let h = try Homestead(
            config: AppConfig(
                clientId: "",
                clientName: "Chorely",
                redirectUri: "app.chorely:/oauth",
                scopes: ["grocery_items:write"],
                dataDir: dir,
                schemaVersion: 1,
                collectionsJson: schema),
            secrets: MemoryStore())
        XCTAssertEqual(h.status(), .signedOut)
        _ = try h.create(collection: "grocery_items", json: #"{"item": "Cat food"}"#)
        XCTAssertEqual(try h.pendingChanges(), 1)
        XCTAssertEqual(try h.records(collection: "grocery_items").count, 1)
        XCTAssertThrowsError(try h.syncSchema())
        XCTAssertThrowsError(try h.getState())
        XCTAssertThrowsError(try h.uploadBlob(data: Data([1, 2, 3]), contentType: "application/octet-stream"))
    }
}
