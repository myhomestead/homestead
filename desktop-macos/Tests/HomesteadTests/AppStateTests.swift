import Foundation
import XCTest
@testable import HomesteadUI

actor FakeHubAPI: HubAPI {
    var homestead: HomesteadInfo
    var backupRuns = 0
    var recoveryKeyValue = "HOME-7K4P-9X2M-Q8VN-3T6R"
    var backupSettingsValue: BackupSettings
    var lastBootstrapEmail: String?

    init(
        homestead: HomesteadInfo = HomesteadInfo(
            displayName: "Ellis Homestead",
            origin: "http://localhost:8787",
            lanOrigin: "http://ellis.local:8787",
            setupComplete: true
        ),
        backupSettings: BackupSettings = BackupSettings(enabled: false, folder: "/tmp/backups", recoveryKeySet: false)
    ) {
        self.homestead = homestead
        self.backupSettingsValue = backupSettings
    }

    func setToken(_ token: String?) async {}
    func getHomestead() async throws -> HomesteadInfo { homestead }
    func bootstrapSuperuser(
        setupCode: String,
        email: String,
        password: String,
        displayName: String?,
        homesteadName: String?
    ) async throws -> IssuedToken {
        lastBootstrapEmail = email
        homestead = HomesteadInfo(
            displayName: homesteadName ?? "Homestead",
            origin: "http://localhost:8787",
            lanOrigin: "http://ellis.local:8787",
            setupComplete: true
        )
        return IssuedToken(
            token: "hsx_test",
            superuser: SuperuserSummary(
                id: "su1",
                path: "superusers/su1",
                email: email,
                displayName: displayName
            )
        )
    }
    func localSignIn(localKey: String) async throws -> IssuedToken {
        IssuedToken(token: "hsx_local", principal: "superusers/su1")
    }
    func currentSession() async throws -> CurrentSession {
        CurrentSession(principal: "superusers/su1", role: "superuser", displayName: "Alex")
    }
    func restoreBackup(fileURL: URL, setupCode: String, recoveryKey: String) async throws {
        homestead = HomesteadInfo(displayName: "Restored Homestead", setupComplete: true)
    }
    func restoreBackupFromFolder(folderURL: URL, setupCode: String, recoveryKey: String) async throws {
        homestead = HomesteadInfo(displayName: "Restored Homestead", setupComplete: true)
    }
    func stats() async throws -> HomesteadStats {
        HomesteadStats(collections: ["users": 1, "tasks": 4], apps: 2, openProposals: 0, files: 3)
    }
    func backupSettings() async throws -> BackupSettings { backupSettingsValue }
    func updateBackupSettings(folder: String?, enabled: Bool?) async throws -> BackupSettings {
        backupSettingsValue = BackupSettings(
            enabled: enabled ?? backupSettingsValue.enabled,
            folder: folder ?? backupSettingsValue.folder,
            recoveryKeySet: backupSettingsValue.recoveryKeySet
        )
        return backupSettingsValue
    }
    func createRecoveryKey() async throws -> String {
        backupSettingsValue = BackupSettings(enabled: backupSettingsValue.enabled, folder: backupSettingsValue.folder, recoveryKeySet: true)
        return recoveryKeyValue
    }
    func runBackupNow() async throws { backupRuns += 1 }
    func listBackups() async throws -> BackupListResponse {
        BackupListResponse(results: backupRuns > 0 ? [BackupEntry(name: "snap.hsbackup", createTime: "2026-12-11T10:00:00Z", sizeBytes: 1024)] : [])
    }
    func verifyBackup(recoveryKey: String?) async throws -> BackupVerifyResponse {
        BackupVerifyResponse(ok: true, detail: "OK")
    }
}

@MainActor
final class AppStateTests: XCTestCase {
    func testRefreshDashboardPopulatesStatsAndReachability() async {
        let fake = FakeHubAPI()
        let state = AppState(hubProcess: HubProcess(), client: fake, startObservers: false)
        state.isStarting = false

        await state.refreshDashboardData()

        XCTAssertFalse(state.needsSetup)
        XCTAssertEqual(state.homestead?.displayName, "Ellis Homestead")
        XCTAssertEqual(state.stats?.collections?.count, 2)
        XCTAssertEqual(state.reachabilityLabel, "LAN")
        XCTAssertEqual(state.bestReachableURLString, "http://ellis.local:8787")
        XCTAssertEqual(state.apiURLString, "http://ellis.local:8787/v1/")
        XCTAssertEqual(state.mcpURLString, "http://ellis.local:8787/mcp")
    }

    func testCompleteQuickSetupBootstrapsSuperuser() async throws {
        let fake = FakeHubAPI(
            homestead: HomesteadInfo(displayName: nil, setupComplete: false)
        )
        let proc = HubProcess()
        proc.setupCode = "SETUP-123"
        let state = AppState(hubProcess: proc, client: fake, startObservers: false)
        state.isStarting = false
        state.needsSetup = true

        try await state.completeQuickSetup(
            email: "admin@example.com",
            password: "correct-horse-battery",
            displayName: "Alex",
            homesteadName: "Alex's Homestead"
        )

        XCTAssertFalse(state.needsSetup)
        XCTAssertTrue(state.justCompletedSetup)
        XCTAssertEqual(state.homestead?.displayName, "Alex's Homestead")
        let capturedEmail = await fake.lastBootstrapEmail
        XCTAssertEqual(capturedEmail, "admin@example.com")
    }

    func testRecoveryKeyAndBackupNow() async throws {
        let fake = FakeHubAPI()
        let state = AppState(hubProcess: HubProcess(), client: fake, startObservers: false)
        state.isStarting = false

        let key = try await state.createRecoveryKeyIfNeeded()
        XCTAssertEqual(key, "HOME-7K4P-9X2M-Q8VN-3T6R")
        XCTAssertEqual(state.backupSettings?.recoveryKeySet, true)

        await state.runBackupNow()
        let runs = await fake.backupRuns
        XCTAssertEqual(runs, 1)
        XCTAssertEqual(state.backups?.results.count, 1)
    }
}
