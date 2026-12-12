import Foundation
import XCTest
@testable import HomesteadUI

actor FakeHubAPI: HubAPI {
    var homestead: HomesteadInfo
    var installedApps: [InstalledApp]
    var installedIDs: [String] = []
    var sampleDataSeeded = false
    var backupRuns = 0
    var recoveryKeyValue = "HOME-7K4P-9X2M-Q8VN-3T6R"
    var backupSettingsValue: BackupSettings

    init(
        homestead: HomesteadInfo = HomesteadInfo(
            displayName: "Ellis Homestead",
            origin: "http://localhost:8787",
            lanOrigin: "http://ellis.local:8787",
            setupComplete: true
        ),
        installedApps: [InstalledApp] = [
            InstalledApp(id: "documents", displayName: "Documents", version: "2.0.0", url: "http://documents.apps.localhost:8787/"),
            InstalledApp(id: "grocery-list", displayName: "Grocery List", version: "1.0.0", url: "http://grocery-list.apps.localhost:8787/"),
        ],
        backupSettings: BackupSettings = BackupSettings(enabled: false, folder: "/tmp/backups", recoveryKeySet: false)
    ) {
        self.homestead = homestead
        self.installedApps = installedApps
        self.backupSettingsValue = backupSettings
    }

    func setToken(_ token: String?) async {}
    func getHomestead() async throws -> HomesteadInfo { homestead }
    func completeSetup(setupCode: String, displayName: String, homesteadName: String) async throws -> IssuedToken {
        homestead = HomesteadInfo(
            displayName: homesteadName,
            origin: "http://localhost:8787",
            lanOrigin: "http://ellis.local:8787",
            setupComplete: true
        )
        return IssuedToken(token: "tok_test", principal: "people/\(HubClient.idFromName(displayName))")
    }
    func localSignIn(localKey: String) async throws -> IssuedToken {
        IssuedToken(token: "tok_local", principal: "people/alex")
    }
    func currentSession() async throws -> CurrentSession {
        CurrentSession(principal: "people/alex", role: "admin", displayName: "Alex")
    }
    func restoreBackup(fileURL: URL, setupCode: String, recoveryKey: String) async throws {
        homestead = HomesteadInfo(displayName: "Restored Home", setupComplete: true)
    }
    func restoreBackupFromFolder(folderURL: URL, setupCode: String, recoveryKey: String) async throws {
        homestead = HomesteadInfo(displayName: "Restored Home", setupComplete: true)
    }
    func listApps() async throws -> [InstalledApp] { installedApps }
    func installRegistryApp(id: String) async throws {
        installedIDs.append(id)
        installedApps.append(InstalledApp(id: id, displayName: id.capitalized, version: "1.0.0", url: "http://\(id).apps.localhost:8787/"))
    }
    func seedSampleData() async throws {
        sampleDataSeeded = true
    }
    func stats() async throws -> HomesteadStats {
        HomesteadStats(collections: ["people": 1], apps: installedApps.count, files: 3, sampleDataCount: sampleDataSeeded ? 8 : 0)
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
    func appStorageSettings() async throws -> AppStorageSettings {
        AppStorageSettings(workspaceDir: "/tmp/homestead", appsDir: "/tmp/homestead/apps")
    }
}

@MainActor
final class AppStateTests: XCTestCase {
    func testRefreshDashboardPopulatesAppsAndReachability() async {
        let fake = FakeHubAPI()
        let state = AppState(hubProcess: HubProcess(), client: fake, startObservers: false)
        state.isStarting = false

        await state.refreshDashboardData()

        XCTAssertFalse(state.needsSetup)
        XCTAssertEqual(state.homestead?.displayName, "Ellis Homestead")
        XCTAssertEqual(state.installedApps.count, 2)
        XCTAssertEqual(state.reachabilityLabel, "Home Wi-Fi")
        XCTAssertEqual(state.bestReachableURLString, "http://ellis.local:8787")
        XCTAssertEqual(state.mcpURLString, "http://ellis.local:8787/mcp")
    }

    func testCompleteQuickSetupInstallsStarterAppsAndSeedsSampleData() async throws {
        let fake = FakeHubAPI(
            homestead: HomesteadInfo(displayName: nil, setupComplete: false),
            installedApps: []
        )
        let proc = HubProcess()
        proc.setupCode = "SETUP-123"
        let state = AppState(hubProcess: proc, client: fake, startObservers: false)
        state.isStarting = false
        state.needsSetup = true

        try await state.completeQuickSetup(
            displayName: "Alex",
            homesteadName: "Alex's Homestead",
            starterAppIDs: ["documents", "grocery-list"],
            includeSampleData: true
        )

        XCTAssertFalse(state.needsSetup)
        XCTAssertTrue(state.justCompletedSetup)
        XCTAssertEqual(state.homestead?.displayName, "Alex's Homestead")
        let installed = await fake.installedIDs
        XCTAssertEqual(installed, ["documents", "grocery-list"])
        let seeded = await fake.sampleDataSeeded
        XCTAssertTrue(seeded)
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
