import Foundation
import XCTest
@testable import HomesteadUI

@MainActor
final class AppStateTests: XCTestCase {
    func testRefreshCoreStatePopulatesDashboard() async {
        let mock = MockHubClient()
        let state = AppState(client: mock, hubProcess: HubProcess(), startObservers: false)
        state.isStarting = false

        await state.refreshCoreState()

        XCTAssertFalse(state.needsSetup)
        XCTAssertNil(state.startupError)
        XCTAssertEqual(state.homestead?.displayName, "Ellis Homestead")
        XCTAssertEqual(state.session?.principal, "people/alex")
        XCTAssertEqual(state.installedApps.count, 3)
        XCTAssertEqual(state.stats?.files, 18)
        XCTAssertEqual(state.reachabilityLabel, "Home Wi-Fi")
        XCTAssertEqual(state.menuBarSymbolName, "house.fill")
    }

    func testSubmitWelcomeValidatesAndAdvancesToApps() async throws {
        let mock = MockHubClient(
            homestead: MockFixtures.homesteadNeedsSetup,
            session: nil,
            installedApps: []
        )
        let state = AppState(client: mock, hubProcess: HubProcess(), startObservers: false)
        state.isStarting = false
        state.needsSetup = true
        state.adminName = "   "
        state.manualSetupCode = "CODE-123"

        do {
            try await state.submitWelcome()
            XCTFail("Expected empty adminName validation error")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("Enter your name"))
        }

        state.adminName = "Alex"
        state.manualSetupCode = ""
        do {
            try await state.submitWelcome()
            XCTFail("Expected empty setupCode validation error")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("setup code"))
        }

        state.manualSetupCode = "CODE-123"
        state.selectedEmblem = "🌲"
        state.selectedAccentHex = "#25638f"
        try await state.submitWelcome()

        XCTAssertFalse(state.needsSetup)
        XCTAssertEqual(state.setupStep, .apps)
        XCTAssertEqual(state.session?.displayName, "Alex")
        XCTAssertEqual(state.homestead?.displayName, "Alex's Homestead")
        XCTAssertEqual(state.homestead?.emblem, "🌲")
        XCTAssertEqual(state.homestead?.accentColor, "#25638f")
        XCTAssertFalse(state.catalog.isEmpty)
        let recordedName = await mock.completedSetupDisplayName
        XCTAssertEqual(recordedName, "Alex")

        try await state.saveAppWish("Track our dog's meds")
        XCTAssertEqual(state.appWishes, ["Track our dog's meds"])
        let wishes = await mock.savedAppWishes
        XCTAssertEqual(wishes, ["Track our dog's meds"])
    }

    func testInstallAppUpdatesInstalledListAndClearsSpinner() async throws {
        let mock = MockHubClient(installedApps: [])
        let state = AppState(client: mock, hubProcess: HubProcess(), startObservers: false)
        let item = MockFixtures.catalog[0]

        try await state.installApp(item)

        XCTAssertFalse(state.installingAppIDs.contains(item.id))
        XCTAssertTrue(state.installedApps.contains(where: { $0.id == item.id }))
    }

    func testPrepareBackupsCreatesRecoveryKeyWhenUnset() async {
        let mock = MockHubClient(
            backupSettings: BackupSettings(
                enabled: false,
                folder: "",
                recoveryKeySet: false,
                suggestedFolders: []
            )
        )
        let state = AppState(client: mock, hubProcess: HubProcess(), startObservers: false)

        await state.prepareBackupsStep()

        XCTAssertEqual(state.recoveryKey, "HOME-7K4P-9X2M-Q8VN-3T6R")
    }

    func testChooseBackupFolderAndVerifyLatest() async throws {
        let mock = MockHubClient()
        let state = AppState(client: mock, hubProcess: HubProcess(), startObservers: false)

        try await state.chooseBackupFolder(path: "/tmp/backups", label: "Backups")

        let count = await mock.backupNowCount
        XCTAssertEqual(count, 1)
        XCTAssertEqual(state.backupSettings?.folder, "/tmp/backups")
        XCTAssertFalse(state.isBackingUp)

        try await state.verifyLatestBackup()
        XCTAssertEqual(state.lastVerifyResult?.ok, true)
        XCTAssertFalse(state.isVerifyingBackup)
    }

    func testStatusHelpersAcrossStates() {
        let starting = AppState.preview(.starting)
        XCTAssertEqual(starting.healthSummaryLine, "Starting…")

        let errored = AppState.preview(.error("Boom"))
        XCTAssertEqual(errored.healthSummaryLine, "Not running")
        XCTAssertEqual(errored.menuBarSymbolName, "house.badge.exclamationmark")

        let backingUp = AppState.preview(.backingUp)
        XCTAssertEqual(backingUp.healthSummaryLine, "Backing up…")
        XCTAssertEqual(backingUp.menuBarSymbolName, "icloud.and.arrow.up")

        let localOnly = AppState.preview(.localOnly)
        XCTAssertEqual(localOnly.reachabilityLabel, "This Mac only")
        XCTAssertEqual(localOnly.bestReachableURLString, "http://localhost:8787")

        let running = AppState.preview(.running)
        running.tailscale = TailscaleStatus(active: true, running: true, origin: "https://ellis.ts.net")
        XCTAssertEqual(running.reachabilityLabel, "Tailscale")
        XCTAssertEqual(running.bestReachableURLString, "https://ellis.ts.net")
    }

    func testPrepareAssistantStepAndSelectDefaultAgent() async throws {
        let mock = MockHubClient()
        let state = AppState(client: mock, hubProcess: HubProcess(), startObservers: false)

        await state.prepareAssistantStep()
        XCTAssertNil(state.agentHarnesses?.defaultAgent)
        XCTAssertEqual(state.agentHarnesses?.mcpURL, "http://localhost:8787/mcp")

        try await state.selectDefaultAgent("codex")
        XCTAssertEqual(state.agentHarnesses?.defaultAgent, "codex")
    }
}
