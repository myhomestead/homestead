import Darwin
import Foundation
import XCTest
@testable import HomesteadUI

private final class SetupCodeBox: @unchecked Sendable {
    private let lock = NSLock()
    private var code: String?

    func set(_ value: String) {
        lock.withLock {
            code = value
        }
    }

    func get() -> String? {
        lock.withLock { code }
    }
}

/// End-to-end Rust↔Swift contract test against a real `homestead-hub` binary.
/// Runs automatically when `target/debug/homestead-hub` (or `HOMESTEAD_HUB_BIN`) exists,
/// or fails fast if `HOMESTEAD_LIVE_HUB_TEST=1` is set and the binary is missing.
final class HubLiveIntegrationTests: XCTestCase {
    func testLiveHubSetupAndCoreEndpoints() async throws {
        let required = ProcessInfo.processInfo.environment["HOMESTEAD_LIVE_HUB_TEST"] == "1"
        guard let binary = HubProcess.locateHubBinary() else {
            if required {
                XCTFail("HOMESTEAD_LIVE_HUB_TEST=1 but homestead-hub binary was not found.")
            }
            throw XCTSkip("Build homestead-hub first (`cargo build -p homestead-hub`) to run live Rust↔Swift contract tests.")
        }

        let port = try allocateFreeLoopbackPort()
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("homestead-live-test-\(UUID().uuidString)", isDirectory: true)
        let backupDir = tempDir.appendingPathComponent("backups", isDirectory: true)
        let appsDir = tempDir.appendingPathComponent("apps", isDirectory: true)
        try FileManager.default.createDirectory(at: backupDir, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: appsDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let proc = HubProcess(dataDir: tempDir, port: port)
        let process = Process()
        process.executableURL = binary
        process.arguments = [
            "--db", proc.dbFileURL.path,
            "--apps-dir", appsDir.path,
            "--listen", "127.0.0.1:\(port)",
            "--origin", "http://localhost:\(port)",
        ]

        let outPipe = Pipe()
        let errPipe = Pipe()
        process.standardOutput = outPipe
        process.standardError = errPipe

        let setupCodeBox = SetupCodeBox()
        outPipe.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            if data.isEmpty {
                handle.readabilityHandler = nil
                return
            }
            guard let text = String(data: data, encoding: .utf8) else { return }
            for line in text.split(separator: "\n") {
                if let range = line.range(of: "Setup code: ") {
                    let code = String(line[range.upperBound...]).trimmingCharacters(in: .whitespacesAndNewlines)
                    if !code.isEmpty {
                        setupCodeBox.set(code)
                    }
                }
            }
        }
        errPipe.fileHandleForReading.readabilityHandler = { handle in
            if handle.availableData.isEmpty {
                handle.readabilityHandler = nil
            }
        }

        try process.run()
        defer {
            outPipe.fileHandleForReading.readabilityHandler = nil
            errPipe.fileHandleForReading.readabilityHandler = nil
            if process.isRunning {
                process.terminate()
                process.waitUntilExit()
            }
        }

        let client = HubClient(baseURL: URL(string: "http://127.0.0.1:\(port)")!)

        // Wait up to 8s for hub HTTP server and setup code.
        var initialInfo: HomesteadInfo?
        for _ in 0..<40 {
            if let info = try? await client.getHomestead(), setupCodeBox.get() != nil {
                initialInfo = info
                break
            }
            try await Task.sleep(for: .milliseconds(200))
        }

        let info = try XCTUnwrap(initialInfo, "homestead-hub did not become ready on port \(port)")
        XCTAssertFalse(info.setupComplete)

        let code = try XCTUnwrap(setupCodeBox.get(), "Did not capture Setup code from homestead-hub stdout")

        // Complete setup
        let issued = try await client.completeSetup(
            setupCode: code,
            displayName: "Alex Test",
            homesteadName: "Alex's Homestead"
        )
        XCTAssertFalse(issued.token.isEmpty)
        XCTAssertEqual(issued.principal, "people/alex-test")

        let afterSetup = try await client.getHomestead()
        XCTAssertTrue(afterSetup.setupComplete)

        let session = try await client.currentSession()
        XCTAssertEqual(session.principal, "people/alex-test")

        // Install a starter app, seed sample data, and verify core dashboard endpoints
        try await client.installRegistryApp(id: "grocery-list")
        try await client.seedSampleData()

        let apps = try await client.listApps()
        XCTAssertEqual(apps.count, 1)
        XCTAssertEqual(apps[0].id, "grocery-list")

        let backupSettings = try await client.backupSettings()
        XCTAssertFalse(backupSettings.recoveryKeySet)

        let recoveryKey = try await client.createRecoveryKey()
        XCTAssertFalse(recoveryKey.isEmpty)

        let updatedSettings = try await client.updateBackupSettings(folder: backupDir.path, enabled: true)
        XCTAssertTrue(updatedSettings.enabled)
        XCTAssertTrue(updatedSettings.recoveryKeySet)

        try await client.runBackupNow()
        let backups = try await client.listBackups()
        XCTAssertFalse(backups.results.isEmpty)

        let verify = try await client.verifyBackup(recoveryKey: recoveryKey)
        XCTAssertTrue(verify.ok)

        let stats = try await client.stats()
        XCTAssertEqual(stats.apps, 1)
        XCTAssertGreaterThan(stats.sampleDataCount ?? 0, 0)
    }

    private func allocateFreeLoopbackPort() throws -> UInt16 {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
        defer { close(fd) }

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = 0
        addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))

        let bindResult = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.bind(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bindResult == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }

        var boundAddr = sockaddr_in()
        var len = socklen_t(MemoryLayout<sockaddr_in>.size)
        let nameResult = withUnsafeMutablePointer(to: &boundAddr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                getsockname(fd, sockPtr, &len)
            }
        }
        guard nameResult == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
        return UInt16(bigEndian: boundAddr.sin_port)
    }
}
