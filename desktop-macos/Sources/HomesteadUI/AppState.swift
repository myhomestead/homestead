import AppKit
import Foundation
import Network
import SwiftUI

@MainActor
public final class AppState: ObservableObject {
    public let hubProcess: HubProcess
    public let client: any HubAPI
    public let notifier: any ProposalNotifying

    @Published public var isStarting = true
    @Published public var startupError: String?
    @Published public var homestead: HomesteadInfo?
    @Published public var session: CurrentSession?
    @Published public var needsSetup = false
    @Published public var justCompletedSetup = false

    @Published public var stats: HomesteadStats?
    @Published public var pendingProposals: [ProposalSummary] = []
    @Published public var decidingProposalIDs: Set<String> = []
    @Published public var proposalActionError: String?
    @Published public var backupSettings: BackupSettings?
    @Published public var backups: BackupListResponse?
    @Published public var recoveryKey: String?
    @Published public var pendingRestoreURL: URL?

    @Published public var isBackingUp = false
    @Published public var backupMessage: String?
    @Published public var hubLogs: [String] = []

    @Published public var keepAwake = false {
        didSet {
            guard observersEnabled else { return }
            hubProcess.setKeepAwake(keepAwake)
            UserDefaults.standard.set(keepAwake, forKey: "homestead.keepAwake")
        }
    }
    @Published public var proposalNotificationsEnabled = true {
        didSet {
            guard observersEnabled else { return }
            UserDefaults.standard.set(proposalNotificationsEnabled, forKey: "homestead.proposalNotifications")
            if proposalNotificationsEnabled {
                Task { await notifier.requestAuthorizationIfNeeded() }
            }
        }
    }
    @Published public var launchAtLogin = false

    private let observersEnabled: Bool
    private var wakeObserver: NSObjectProtocol?
    private let pathMonitor = NWPathMonitor()
    private let pathQueue = DispatchQueue(label: "dev.myhomestead.network-monitor")
    private var proposalWatcherTask: Task<Void, Never>?
    private var notifiedProposalIDs: Set<String> = []
    private var hasSeededProposals = false
    private var lastProposalCursor: String?

    public init(
        hubProcess: HubProcess = HubProcess(),
        client: (any HubAPI)? = nil,
        notifier: (any ProposalNotifying)? = nil,
        startObservers: Bool = true
    ) {
        self.hubProcess = hubProcess
        let hubURL = URL(string: "http://localhost:\(hubProcess.listenPort)") ?? HubProcess.baseURL
        self.client = client ?? HubClient(baseURL: hubURL)
        self.notifier = notifier ?? UserNotificationProposalNotifier()
        self.observersEnabled = startObservers

        if startObservers {
            let savedKeepAwake = UserDefaults.standard.bool(forKey: "homestead.keepAwake")
            self.keepAwake = savedKeepAwake
            if UserDefaults.standard.object(forKey: "homestead.proposalNotifications") != nil {
                self.proposalNotificationsEnabled = UserDefaults.standard.bool(forKey: "homestead.proposalNotifications")
            }
            self.launchAtLogin = HubProcess.launchAtLoginEnabled
            hubProcess.setKeepAwake(savedKeepAwake)

            hubProcess.onLogLine = { [weak self] line in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.hubLogs.append(line)
                    if self.hubLogs.count > 1000 {
                        self.hubLogs.removeFirst(self.hubLogs.count - 1000)
                    }
                }
            }
            hubProcess.onUnexpectedExit = { [weak self] status in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.startupError = "Homestead stopped unexpectedly (exit code \(status))."
                    self.isStarting = false
                }
            }

            wakeObserver = NSWorkspace.shared.notificationCenter.addObserver(
                forName: NSWorkspace.didWakeNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                Task { @MainActor [weak self] in
                    await self?.refreshDashboardData()
                }
            }

            pathMonitor.pathUpdateHandler = { [weak self] _ in
                Task { @MainActor [weak self] in
                    guard let self, !self.isStarting, !self.needsSetup else { return }
                    await self.refreshCoreState()
                }
            }
            pathMonitor.start(queue: pathQueue)
        }
    }

    // MARK: - Computed Status

    public var menuBarSymbolName: String {
        if startupError != nil {
            return "exclamationmark.triangle"
        }
        if isStarting || isBackingUp {
            return "house.circle"
        }
        return "house.fill"
    }

    public var bestReachableURLString: String? {
        if let origin = homestead?.origin, !origin.isEmpty { return origin }
        return "http://localhost:\(hubProcess.listenPort)"
    }

    public var apiURLString: String {
        let base = (bestReachableURLString ?? "http://localhost:\(hubProcess.listenPort)")
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        return "\(base)/v1/"
    }

    public var mcpURLString: String {
        let base = (bestReachableURLString ?? "http://localhost:\(hubProcess.listenPort)")
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        return "\(base)/mcp"
    }

    public var reachabilityLabel: String {
        if let origin = homestead?.origin, origin.hasPrefix("https://") {
            return "HTTPS"
        }
        return "Local"
    }

    public var pendingProposalsCount: Int {
        if hasSeededProposals || !pendingProposals.isEmpty {
            return pendingProposals.count
        }
        return stats?.openProposals ?? 0
    }

    public var healthSummaryLine: String {
        if startupError != nil { return "Needs attention" }
        if isStarting { return "Starting…" }
        if needsSetup { return "Ready for setup" }
        if isBackingUp { return "Backing up…" }
        let secondary: String
        if pendingProposalsCount > 0 {
            secondary = "\(pendingProposalsCount) pending \(pendingProposalsCount == 1 ? "proposal" : "proposals")"
        } else if let latest = backups?.results.first?.createTime {
            secondary = "Backup \(Formatters.relativeDate(from: latest))"
        } else if let count = stats?.collections?.count {
            secondary = "\(count) \(count == 1 ? "collection" : "collections")"
        } else {
            secondary = "Running"
        }
        return "\(reachabilityLabel) · \(secondary)"
    }

    public var workspaceFolderURL: URL {
        hubProcess.workspaceDir
    }

    // MARK: - Lifecycle

    public func boot() async {
        isStarting = true
        startupError = nil

        if !hubProcess.isRunning {
            do {
                try hubProcess.start()
            } catch {
                startupError = error.localizedDescription
                isStarting = false
                return
            }
        }

        for _ in 0..<40 {
            if let info = try? await client.getHomestead() {
                self.homestead = info
                self.needsSetup = !info.setupComplete
                self.isStarting = false
                if info.setupComplete {
                    await signInLocallyIfPossible()
                    await refreshDashboardData()
                    if observersEnabled {
                        startProposalWatcher()
                    }
                }
                return
            }
            try? await Task.sleep(for: .milliseconds(250))
        }

        startupError = "Homestead took too long to start. Open Server Logs for details."
        isStarting = false
    }

    public func signInLocallyIfPossible() async {
        guard let key = hubProcess.localKey, !key.isEmpty else { return }
        if let _ = try? await client.localSignIn(localKey: key) {
            self.session = try? await client.currentSession()
        }
    }

    public func refreshCoreState() async {
        guard let info = try? await client.getHomestead() else { return }
        self.homestead = info
        self.needsSetup = !info.setupComplete
        if info.setupComplete && session == nil {
            await signInLocallyIfPossible()
        }
    }

    public func refreshDashboardData() async {
        await refreshCoreState()
        guard !needsSetup else { return }
        async let statsTask = client.stats()
        async let backupSettingsTask = client.backupSettings()
        async let backupsTask = client.listBackups()
        async let proposalsTask = client.listProposals(status: "pending", maxPageSize: 50)

        if let s = try? await statsTask { self.stats = s }
        if let bs = try? await backupSettingsTask { self.backupSettings = bs }
        if let bl = try? await backupsTask { self.backups = bl }
        if let pl = try? await proposalsTask {
            await applyPendingProposalsSnapshot(pl.results, notifyNew: hasSeededProposals)
        }
    }

    // MARK: - Proposals & Notifications

    public func startProposalWatcher() {
        proposalWatcherTask?.cancel()
        proposalWatcherTask = Task { [weak self] in
            guard let self else { return }
            await self.notifier.configure(
                onApprove: { [weak self] proposalID in
                    await self?.approveProposal(id: proposalID)
                },
                onReject: { [weak self] proposalID in
                    await self?.rejectProposal(id: proposalID)
                },
                onOpenInbox: { [weak self] in
                    await MainActor.run {
                        self?.openWebConsole(route: "/inbox")
                    }
                }
            )
            if self.proposalNotificationsEnabled {
                await self.notifier.requestAuthorizationIfNeeded()
            }

            // Seed initial pending list without spamming alerts for already-existing items.
            if let initial = try? await self.client.listProposals(status: "pending", maxPageSize: 50) {
                await self.applyPendingProposalsSnapshot(initial.results, notifyNew: false)
            }

            while !Task.isCancelled {
                do {
                    let stream = try await self.client.streamProposalEvents(since: self.lastProposalCursor)
                    for try await event in stream {
                        if Task.isCancelled { break }
                        await self.handleProposalEvent(event)
                    }
                } catch {
                    if Task.isCancelled { break }
                }

                // Back off briefly, refresh auth & proposals to catch anything missed during reconnect.
                try? await Task.sleep(for: .seconds(2))
                if Task.isCancelled { break }
                await self.signInLocallyIfPossible()
                if let refreshed = try? await self.client.listProposals(status: "pending", maxPageSize: 50) {
                    await self.applyPendingProposalsSnapshot(refreshed.results, notifyNew: true)
                }
            }
        }
    }

    public func applyPendingProposalsSnapshot(_ proposals: [ProposalSummary], notifyNew: Bool) async {
        let wasSeeded = hasSeededProposals
        hasSeededProposals = true
        let pendingOnly = proposals.filter { $0.status == "pending" }
        let activeIDs = Set(pendingOnly.map(\.id))

        for previous in pendingProposals where !activeIDs.contains(previous.id) {
            await notifier.removeNotification(forProposalID: previous.id)
        }

        self.pendingProposals = pendingOnly

        if !wasSeeded && !notifyNew {
            notifiedProposalIDs.formUnion(activeIDs)
            return
        }

        if notifyNew && proposalNotificationsEnabled {
            for proposal in pendingOnly where !notifiedProposalIDs.contains(proposal.id) {
                notifiedProposalIDs.insert(proposal.id)
                await notifier.notifyNewProposal(proposal)
            }
        }
    }

    public func handleProposalEvent(_ event: ProposalChangeEvent) async {
        if let cursor = event.cursor, !cursor.isEmpty {
            lastProposalCursor = cursor
        }
        hasSeededProposals = true
        let proposal = event.record
        if proposal.status == "pending" {
            if let idx = pendingProposals.firstIndex(where: { $0.id == proposal.id }) {
                pendingProposals[idx] = proposal
            } else {
                pendingProposals.insert(proposal, at: 0)
            }
            if proposalNotificationsEnabled && !notifiedProposalIDs.contains(proposal.id) {
                notifiedProposalIDs.insert(proposal.id)
                await notifier.notifyNewProposal(proposal)
            }
        } else {
            pendingProposals.removeAll { $0.id == proposal.id }
            await notifier.removeNotification(forProposalID: proposal.id)
        }
    }

    public func approveProposal(id: String) async {
        guard !decidingProposalIDs.contains(id) else { return }
        decidingProposalIDs.insert(id)
        proposalActionError = nil
        defer { decidingProposalIDs.remove(id) }
        do {
            _ = try await client.approveProposal(
                id: id,
                note: "Approved from Homestead Mac App",
                force: false
            )
            pendingProposals.removeAll { $0.id == id }
            await notifier.removeNotification(forProposalID: id)
            Haptics.tap(.generic)
        } catch {
            proposalActionError = error.localizedDescription
        }
    }

    public func rejectProposal(id: String) async {
        guard !decidingProposalIDs.contains(id) else { return }
        decidingProposalIDs.insert(id)
        proposalActionError = nil
        defer { decidingProposalIDs.remove(id) }
        do {
            _ = try await client.rejectProposal(
                id: id,
                reason: "Rejected from Homestead Mac App"
            )
            pendingProposals.removeAll { $0.id == id }
            await notifier.removeNotification(forProposalID: id)
            Haptics.tap(.generic)
        } catch {
            proposalActionError = error.localizedDescription
        }
    }

    // MARK: - Quick Start Actions

    public func completeQuickSetup(
        email: String,
        password: String,
        displayName: String? = nil,
        homesteadName: String? = nil
    ) async throws {
        guard let code = hubProcess.setupCode, !code.isEmpty else {
            throw HubAPIError.server(status: 0, message: "Setup code is not ready yet. Try again in a moment.")
        }
        let cleanEmail = email.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanEmail.isEmpty, cleanEmail.contains("@") else {
            throw HubAPIError.server(status: 400, message: "Enter a valid superuser email address.")
        }
        guard password.count >= 8 else {
            throw HubAPIError.server(status: 400, message: "Password must be at least 8 characters.")
        }
        _ = try await client.bootstrapSuperuser(
            setupCode: code,
            email: cleanEmail,
            password: password,
            displayName: displayName,
            homesteadName: homesteadName
        )
        self.justCompletedSetup = true
        self.needsSetup = false
        await refreshDashboardData()
        if observersEnabled {
            startProposalWatcher()
        }
        Haptics.tap(.levelChange)
    }

    public func restoreFromBackup(url: URL, recoveryKey: String) async throws {
        guard let code = hubProcess.setupCode, !code.isEmpty else {
            throw HubAPIError.server(status: 0, message: "Setup code is not available for restore.")
        }
        var isDir: ObjCBool = false
        FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir)
        if isDir.boolValue {
            try await client.restoreBackupFromFolder(folderURL: url, setupCode: code, recoveryKey: recoveryKey)
        } else {
            try await client.restoreBackup(fileURL: url, setupCode: code, recoveryKey: recoveryKey)
        }
        self.pendingRestoreURL = nil
        self.justCompletedSetup = true
        self.needsSetup = false
        await signInLocallyIfPossible()
        await refreshDashboardData()
        if observersEnabled {
            startProposalWatcher()
        }
        Haptics.tap(.levelChange)
    }

    public func createRecoveryKeyIfNeeded() async throws -> String {
        if let existing = recoveryKey, !existing.isEmpty {
            return existing
        }
        let key = try await client.createRecoveryKey()
        self.recoveryKey = key
        self.backupSettings = try? await client.backupSettings()
        return key
    }

    public func runBackupNow() async {
        guard !isBackingUp else { return }
        isBackingUp = true
        backupMessage = nil
        defer { isBackingUp = false }
        do {
            try await client.runBackupNow()
            self.backups = try? await client.listBackups()
            self.backupMessage = "Backup complete."
            Haptics.tap(.generic)
        } catch {
            self.backupMessage = error.localizedDescription
        }
    }

    // MARK: - Mac Actions

    public func openWebConsole(route: String? = nil) {
        NSWorkspace.shared.open(hubProcess.consoleURL(route: route))
    }

    public func revealDataFolder() {
        let url = hubProcess.dataDir
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        NSWorkspace.shared.open(url)
    }

    public func toggleLaunchAtLogin(_ enabled: Bool) {
        do {
            try HubProcess.setLaunchAtLogin(enabled)
            self.launchAtLogin = HubProcess.launchAtLoginEnabled
        } catch {
            self.launchAtLogin = HubProcess.launchAtLoginEnabled
        }
    }

    public func restartHub() async {
        proposalWatcherTask?.cancel()
        proposalWatcherTask = nil
        hubProcess.stop()
        await boot()
    }

    public func shutdown() {
        proposalWatcherTask?.cancel()
        proposalWatcherTask = nil
        pathMonitor.cancel()
        if let wakeObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(wakeObserver)
            self.wakeObserver = nil
        }
        hubProcess.stop()
    }
}
