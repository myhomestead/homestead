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
        let defaultDir = HubProcess.resolveDataDirectory(environment: [:])
        XCTAssertTrue(defaultDir.path.hasSuffix("dev.myhomestead.homestead2"))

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
            proc.consoleURL(route: "/proposals").absoluteString,
            "http://localhost:19999/#local=secret-local-key&route=/proposals"
        )
        XCTAssertEqual(
            proc.setupURL(step: .phone).absoluteString,
            "http://localhost:19999/#local=secret-local-key&step=phone"
        )
        XCTAssertEqual(
            proc.setupURL(step: .welcome, restore: true).absoluteString,
            "http://localhost:19999/#local=secret-local-key&restore=1"
        )
    }

    func testDevLaunchOptionsParsing() {
        let empty = DevLaunchOptions.parse(arguments: ["Homestead"], environment: [:])
        XCTAssertFalse(empty.mockMode)
        XCTAssertFalse(empty.openSetupOnLaunch)
        XCTAssertNil(empty.initialSetupStep)
        XCTAssertFalse(empty.openLogsOnLaunch)

        let cli = DevLaunchOptions.parse(
            arguments: ["Homestead", "--mock-state=phoneConnected", "--step=backups", "--open-logs"],
            environment: [:]
        )
        XCTAssertTrue(cli.mockMode)
        XCTAssertEqual(cli.mockState, .phoneConnected)
        XCTAssertTrue(cli.openSetupOnLaunch)
        XCTAssertEqual(cli.initialSetupStep, .backups)
        XCTAssertTrue(cli.openLogsOnLaunch)

        let env = DevLaunchOptions.parse(
            arguments: ["Homestead"],
            environment: [
                "HOMESTEAD_MOCK": "1",
                "HOMESTEAD_SETUP_STEP": "phone",
            ]
        )
        XCTAssertTrue(env.mockMode)
        XCTAssertTrue(env.openSetupOnLaunch)
        XCTAssertEqual(env.initialSetupStep, .phone)
    }
}
