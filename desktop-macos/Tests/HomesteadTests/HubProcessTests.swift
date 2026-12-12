import Foundation
import XCTest
@testable import HomesteadUI

final class HubProcessTests: XCTestCase {
    func testResolvePortDefaultsAndOverrides() {
        XCTAssertEqual(HubProcess.resolvePort(environment: [:]), 8787)
        XCTAssertEqual(HubProcess.resolvePort(environment: ["HOMESTEAD_PORT": "18787"]), 18787)
        XCTAssertEqual(HubProcess.resolvePort(environment: ["HOMESTEAD_PORT": "0"]), 8787)
        XCTAssertEqual(HubProcess.resolvePort(environment: ["HOMESTEAD_PORT": "not-a-port"]), 8787)
    }

    func testResolveDataDirectoryDefaultsAndOverrides() {
        let defaultWorkspace = HubProcess.resolveWorkspaceDirectory(environment: [:])
        XCTAssertTrue(defaultWorkspace.path.hasSuffix("/homestead"))

        let customWorkspace = HubProcess.resolveWorkspaceDirectory(environment: ["HOMESTEAD_DIR": "/tmp/my-homestead"])
        XCTAssertEqual(customWorkspace.path, "/tmp/my-homestead")

        let defaultDir = HubProcess.resolveDataDirectory(environment: [:])
        XCTAssertTrue(defaultDir.path.hasSuffix("/homestead/data"))

        let derivedDir = HubProcess.resolveDataDirectory(environment: ["HOMESTEAD_DIR": "/tmp/my-homestead"])
        XCTAssertEqual(derivedDir.path, "/tmp/my-homestead/data")

        let customDir = HubProcess.resolveDataDirectory(environment: ["HOMESTEAD_DATA_DIR": "/tmp/homestead-test-dir"])
        XCTAssertEqual(customDir.path, "/tmp/homestead-test-dir")
    }

    func testConsoleURLRespectsPortAndLocalKey() throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("homestead-hubprocess-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let proc = HubProcess(dataDir: tempDir, port: 19999)
        XCTAssertEqual(proc.consoleURL.absoluteString, "http://localhost:19999/")

        try "secret-local-key\n".write(to: proc.localKeyFileURL, atomically: true, encoding: .utf8)
        XCTAssertEqual(proc.consoleURL.absoluteString, "http://localhost:19999/#local=secret-local-key")
        XCTAssertEqual(
            proc.consoleURL(route: "/settings").absoluteString,
            "http://localhost:19999/#local=secret-local-key&route=/settings"
        )
    }

    func testDevLaunchOptionsParsing() {
        let empty = DevLaunchOptions.current(arguments: ["Homestead"])
        XCTAssertFalse(empty.openQuickStartOnLaunch)
        XCTAssertFalse(empty.openLogsOnLaunch)

        let cli = DevLaunchOptions.current(arguments: ["Homestead", "--open-quickstart", "--open-logs"])
        XCTAssertTrue(cli.openQuickStartOnLaunch)
        XCTAssertTrue(cli.openLogsOnLaunch)
    }
}
