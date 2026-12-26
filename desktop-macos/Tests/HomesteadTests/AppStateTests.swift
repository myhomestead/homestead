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
    var proposals: [ProposalSummary] = []
    var approvedIDs: [String] = []
    var rejectedIDs: [String] = []

    func verifyBackup(recoveryKey: String?) async throws -> BackupVerifyResponse {
        BackupVerifyResponse(ok: true, detail: "OK")
    }
    func listProposals(status: String?, maxPageSize: Int) async throws -> ProposalListResponse {
        let filtered = status == nil ? proposals : proposals.filter { $0.status == status }
        return ProposalListResponse(results: Array(filtered.prefix(maxPageSize)))
    }
    func approveProposal(id: String, note: String?, force: Bool) async throws -> ProposalDecisionResponse {
        approvedIDs.append(id)
        let existing = proposals.first(where: { $0.id == id }) ?? ProposalSummary(id: id, title: "Approved")
        let updated = ProposalSummary(
            id: existing.id,
            status: "approved",
            title: existing.title,
            reason: existing.reason,
            proposedBy: existing.proposedBy,
            decidedBy: "superusers/su1",
            decisionNote: note
        )
        proposals.removeAll { $0.id == id }
        return ProposalDecisionResponse(proposal: updated)
    }
    func rejectProposal(id: String, reason: String?) async throws -> ProposalDecisionResponse {
        rejectedIDs.append(id)
        let existing = proposals.first(where: { $0.id == id }) ?? ProposalSummary(id: id, title: "Rejected")
        let updated = ProposalSummary(
            id: existing.id,
            status: "rejected",
            title: existing.title,
            reason: existing.reason,
            proposedBy: existing.proposedBy,
            decidedBy: "superusers/su1",
            decisionNote: reason
        )
        proposals.removeAll { $0.id == id }
        return ProposalDecisionResponse(proposal: updated)
    }
    func streamProposalEvents(since: String?) async throws -> AsyncThrowingStream<ProposalChangeEvent, Error> {
        AsyncThrowingStream { continuation in
            continuation.finish()
        }
    }
}

actor FakeProposalNotifier: ProposalNotifying {
    var notifiedIDs: [String] = []
    var removedIDs: [String] = []

    func configure(
        onApprove: @escaping @Sendable (String) async -> Void,
        onReject: @escaping @Sendable (String) async -> Void,
        onOpenInbox: @escaping @Sendable () async -> Void
    ) async {}
    func requestAuthorizationIfNeeded() async {}
    func notifyNewProposal(_ proposal: ProposalSummary) async {
        notifiedIDs.append(proposal.id)
    }
    func removeNotification(forProposalID id: String) async {
        removedIDs.append(id)
    }
}

@MainActor
final class AppStateTests: XCTestCase {
    func testRefreshDashboardPopulatesStatsAndReachability() async {
        let fake = FakeHubAPI()
        let state = AppState(hubProcess: HubProcess(), client: fake, notifier: FakeProposalNotifier(), startObservers: false)
        state.isStarting = false

        await state.refreshDashboardData()

        XCTAssertFalse(state.needsSetup)
        XCTAssertEqual(state.homestead?.displayName, "Ellis Homestead")
        XCTAssertEqual(state.stats?.collections?.count, 2)
        XCTAssertEqual(state.reachabilityLabel, "Local")
        XCTAssertEqual(state.bestReachableURLString, "http://localhost:8787")
        XCTAssertEqual(state.apiURLString, "http://localhost:8787/v1/")
        XCTAssertEqual(state.mcpURLString, "http://localhost:8787/mcp")
    }

    func testCompleteQuickSetupBootstrapsSuperuser() async throws {
        let fake = FakeHubAPI(
            homestead: HomesteadInfo(displayName: nil, setupComplete: false)
        )
        let proc = HubProcess()
        proc.setupCode = "SETUP-123"
        let state = AppState(hubProcess: proc, client: fake, notifier: FakeProposalNotifier(), startObservers: false)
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
        let state = AppState(hubProcess: HubProcess(), client: fake, notifier: FakeProposalNotifier(), startObservers: false)
        state.isStarting = false

        let key = try await state.createRecoveryKeyIfNeeded()
        XCTAssertEqual(key, "HOME-7K4P-9X2M-Q8VN-3T6R")
        XCTAssertEqual(state.backupSettings?.recoveryKeySet, true)

        await state.runBackupNow()
        let runs = await fake.backupRuns
        XCTAssertEqual(runs, 1)
        XCTAssertEqual(state.backups?.results.count, 1)
    }

    func testProposalEventsNotifyOnceAndClearOnDecision() async {
        let fake = FakeHubAPI()
        let notifier = FakeProposalNotifier()
        let state = AppState(hubProcess: HubProcess(), client: fake, notifier: notifier, startObservers: false)
        state.isStarting = false

        let p1 = ProposalSummary(
            id: "pr_desk",
            status: "pending",
            title: "Create order for standing desk",
            reason: "Ergonomic upgrade",
            proposedBy: "apps/buyer-agent"
        )
        let ev1 = ProposalChangeEvent(path: "proposals/pr_desk", id: "pr_desk", cursor: "10", record: p1)
        await state.handleProposalEvent(ev1)
        // Re-delivering the same pending event must not duplicate notifications.
        await state.handleProposalEvent(ev1)

        XCTAssertEqual(state.pendingProposalsCount, 1)
        let notified = await notifier.notifiedIDs
        XCTAssertEqual(notified, ["pr_desk"])

        // Approving from the menu bar calls API, updates local list, and clears the notification.
        await state.approveProposal(id: "pr_desk")
        XCTAssertEqual(state.pendingProposalsCount, 0)
        let approved = await fake.approvedIDs
        XCTAssertEqual(approved, ["pr_desk"])
        let removed = await notifier.removedIDs
        XCTAssertEqual(removed, ["pr_desk"])

        // A proposal decided externally (e.g. Console UI or Slack) also removes local banner.
        let p2 = ProposalSummary(id: "pr_chair", status: "pending", title: "Buy chair", proposedBy: "apps/buyer-agent")
        await state.handleProposalEvent(ProposalChangeEvent(path: "proposals/pr_chair", id: "pr_chair", cursor: "11", record: p2))
        XCTAssertEqual(state.pendingProposalsCount, 1)

        let p2Rejected = ProposalSummary(id: "pr_chair", status: "rejected", title: "Buy chair", proposedBy: "apps/buyer-agent")
        await state.handleProposalEvent(ProposalChangeEvent(path: "proposals/pr_chair", id: "pr_chair", cursor: "12", record: p2Rejected))
        XCTAssertEqual(state.pendingProposalsCount, 0)
        let removedAfter = await notifier.removedIDs
        XCTAssertEqual(removedAfter, ["pr_desk", "pr_chair"])
    }
}
