import AppKit
import Foundation
import Network
import SwiftUI
import UserNotifications

public enum SetupStep: Int, CaseIterable, Sendable {
    case welcome = 0
    case apps = 1
    case assistant = 2
    case phone = 3
    case backups = 4

    public init?(cliName: String) {
        switch cliName.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "welcome", "0": self = .welcome
        case "apps", "starter-apps", "1": self = .apps
        case "assistant", "agent", "ai", "2": self = .assistant
        case "phone", "connect", "3": self = .phone
        case "backups", "recovery", "4": self = .backups
        default: return nil
        }
    }

    public var webQueryName: String {
        switch self {
        case .welcome: return "welcome"
        case .apps: return "apps"
        case .assistant: return "assistant"
        case .phone: return "phone"
        case .backups: return "backups"
        }
    }
}

@MainActor
public final class AppState: ObservableObject {
    public let hubProcess: HubProcess
    public let client: any HubAPI

    @Published public var isStarting = true
    @Published public var startupError: String?
    @Published public var homestead: HomesteadInfo?
    @Published public var session: CurrentSession?
    @Published public var needsSetup = false
    @Published public var setupOpenedExplicitly = false

    // Setup flow
    @Published public var setupStep: SetupStep = .welcome
    @Published public var adminName: String = NSFullUserName().isEmpty ? "" : NSFullUserName()
    @Published public var homesteadName: String = ""
    @Published public var homesteadNameEdited: Bool = false
    @Published public var selectedEmblem: String = HomesteadAppearance.defaultEmblem
    @Published public var selectedAccentHex: String = HomesteadAppearance.defaultAccentHex
    @Published public var manualSetupCode: String = ""
    @Published public var pendingRestoreFileURL: URL?
    @Published public var appWishes: [String] = []
    @Published public var invitedMemberNames: [String] = []

    public var effectiveHomesteadName: String {
        let manual = homesteadName.trimmingCharacters(in: .whitespacesAndNewlines)
        if homesteadNameEdited && !manual.isEmpty {
            return manual
        }
        if !needsSetup, let existing = homestead?.displayName, !existing.isEmpty {
            return existing
        }
        let first = adminName
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .split(whereSeparator: \.isWhitespace)
            .first
            .map(String.init) ?? ""
        if first.isEmpty {
            return "Our Homestead"
        }
        return first.lowercased().hasSuffix("s") ? "\(first)' Homestead" : "\(first)'s Homestead"
    }

    public var activeAccentPreset: HomesteadAccentPreset {
        HomesteadAppearance.preset(forHex: selectedAccentHex)
    }

    // Apps & stats
    @Published public var installedApps: [InstalledApp] = []
    @Published public var catalog: [CatalogItem] = []
    @Published public var installingAppIDs: Set<String> = []
    @Published public var stats: HomesteadStats?

    // AI Assistant
    @Published public var agentHarnesses: AgentHarnessesStatus?
    @Published public var isConnectingChatGPT = false
    @Published public var chatGPTAuthURL: URL?

    // Phone & network
    @Published public var adminInvite: InviteResponse?
    @Published public var phoneConnectedDevice: String?
    @Published public var tailscale: TailscaleStatus?

    // Backups & recovery
    @Published public var appStorageSettings: AppStorageSettings?
    @Published public var backupSettings: BackupSettings?
    @Published public var backups: BackupListResponse?
    @Published public var recoveryKey: String?
    @Published public var recoveryConfirmed = false
    @Published public var backupStatusMessage: String?
    @Published public var isBackingUp = false
    @Published public var isVerifyingBackup = false
    @Published public var lastVerifyResult: BackupVerifyResponse?

    // Diagnostics
    @Published public var hubLogs: [String] = []

    // Mac preferences
    @Published public var keepAwake = false {
        didSet {
            guard observersEnabled else { return }
            hubProcess.setKeepAwake(keepAwake)
            UserDefaults.standard.set(keepAwake, forKey: "homestead.keepAwake")
        }
    }
    @Published public var launchAtLogin = false
    @Published public var notificationsEnabled = false {
        didSet {
            guard observersEnabled else { return }
            UserDefaults.standard.set(notificationsEnabled, forKey: "homestead.notifications")
            if notificationsEnabled {
                requestNotificationPermissionIfBundled()
            }
        }
    }

    private let observersEnabled: Bool
    private var pollTask: Task<Void, Never>?
    private var agentAuthPollTask: Task<Void, Never>?
    private var networkRefreshTask: Task<Void, Never>?
    private var baselineSessionIDs: Set<String> = []
    private var wakeObserver: NSObjectProtocol?
    private let pathMonitor = NWPathMonitor()
    private let pathQueue = DispatchQueue(label: "dev.myhomestead.network-monitor")

    var hasSetupCodeFromProcess: Bool {
        hubProcess.setupCode != nil
    }

    var isBundledApp: Bool {
        Bundle.main.bundleURL.pathExtension == "app"
    }

    var isPreviewMode: Bool {
        !observersEnabled
    }

    public var pendingProposalsCount: Int {
        stats?.openProposals ?? 0
    }

    public var pendingApprovalsCount: Int {
        stats?.pendingAppApprovals ?? 0
    }

    public var totalPendingAttentionCount: Int {
        pendingProposalsCount + pendingApprovalsCount
    }

    // MARK: - Glanceable Status Helpers

    public var menuBarSymbolName: String {
        if startupError != nil { return "house.badge.exclamationmark" }
        if isBackingUp { return "icloud.and.arrow.up" }
        if needsSetup { return "house.badge.exclamationmark" }
        if totalPendingAttentionCount > 0 { return "house.badge.exclamationmark" }
        return "house.fill"
    }

    public var reachabilityLabel: String {
        if let ts = tailscale, ts.active == true {
            return "Tailscale"
        }
        if let remote = homestead?.remoteAccess, !remote.isEmpty, remote != "local" {
            return "Remote"
        }
        if homestead?.lanIPOrigin != nil || homestead?.lanOrigin != nil {
            return "Home Wi-Fi"
        }
        return "This Mac only"
    }

    public var bestReachableURLString: String? {
        if let fdOrigin = homestead?.frontDoor?.origin, !fdOrigin.isEmpty {
            return fdOrigin
        }
        if let ts = tailscale, ts.active == true, let origin = homestead?.tailscaleOrigin ?? ts.origin {
            return origin
        }
        if let lanIP = homestead?.lanIPOrigin {
            return lanIP
        }
        if let lanMDNS = homestead?.lanOrigin {
            return lanMDNS
        }
        return "http://localhost:\(hubProcess.listenPort)"
    }

    public var lastBackupRelativeTime: String? {
        let iso = backups?.lastBackupTime ?? backups?.results.first?.createTime
        return HomesteadFormatters.relativeTime(fromISO8601: iso)
    }

    public var healthSummaryLine: String {
        if startupError != nil { return "Not running" }
        if isStarting { return "Starting…" }
        if needsSetup { return "Needs setup" }
        if isBackingUp { return "Backing up…" }

        var parts = [reachabilityLabel]
        if let rel = lastBackupRelativeTime {
            parts.append("Backed up \(rel)")
        }
        return parts.joined(separator: " · ")
    }

    public init(
        client: any HubAPI = HubClient(),
        hubProcess: HubProcess = HubProcess(),
        startObservers: Bool = true
    ) {
        self.client = client
        self.hubProcess = hubProcess
        self.observersEnabled = startObservers

        if startObservers {
            self.keepAwake = UserDefaults.standard.bool(forKey: "homestead.keepAwake")
            self.notificationsEnabled = UserDefaults.standard.bool(forKey: "homestead.notifications")
            self.launchAtLogin = HubProcess.launchAtLoginEnabled

            hubProcess.onLogLine = { [weak self] line in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.hubLogs.append(line)
                    if self.hubLogs.count > 500 {
                        self.hubLogs.removeFirst(self.hubLogs.count - 500)
                    }
                }
            }

            hubProcess.onUnexpectedExit = { [weak self] status in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.startupError = "Homestead stopped unexpectedly (exit code \(status))."
                    self.sendNotification(
                        title: "Homestead Stopped",
                        body: "The background hub exited unexpectedly. Open the menu bar icon to restart it."
                    )
                }
            }

            setupSystemObservers()
        }
    }

    private func setupSystemObservers() {
        wakeObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didWakeNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.scheduleEnvironmentRefresh()
            }
        }

        pathMonitor.pathUpdateHandler = { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.scheduleEnvironmentRefresh()
            }
        }
        pathMonitor.start(queue: pathQueue)
    }

    private func scheduleEnvironmentRefresh() {
        guard !isStarting else { return }
        networkRefreshTask?.cancel()
        networkRefreshTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(1))
            guard let self, !Task.isCancelled else { return }
            await self.refreshCoreState()
        }
    }

    // MARK: - Boot & Lifecycle

    private var bootTask: Task<Void, Never>?
    private var hasBooted = false

    public func boot() async {
        if hasBooted && startupError == nil && hubProcess.isRunning {
            return
        }
        if let existing = bootTask {
            await existing.value
            return
        }
        let task = Task { @MainActor in
            await self.performBoot()
        }
        bootTask = task
        await task.value
        bootTask = nil
    }

    private func performBoot() async {
        isStarting = true
        startupError = nil

        // Check if a Homestead is already serving on the configured port; otherwise start ours.
        if (try? await client.getHomestead()) == nil {
            do {
                try hubProcess.start()
            } catch {
                startupError = error.localizedDescription
                isStarting = false
                return
            }

            // Wait up to 6 seconds for the HTTP server to accept connections.
            var ready = false
            for _ in 0..<30 {
                if (try? await client.getHomestead()) != nil {
                    ready = true
                    break
                }
                if !hubProcess.isRunning && startupError != nil {
                    isStarting = false
                    return
                }
                try? await Task.sleep(for: .milliseconds(200))
            }
            if !ready {
                startupError = "Your Homestead took too long to start."
                isStarting = false
                return
            }
        }

        if keepAwake {
            hubProcess.setKeepAwake(true)
        }

        await refreshCoreState()
        hasBooted = true
        isStarting = false
    }

    public func restartHub() async {
        stopPhonePolling()
        hubProcess.stop()
        adminInvite = nil
        await boot()
    }

    public func refreshCoreState() async {
        do {
            let info = try await client.getHomestead()
            self.homestead = info
            if let emblem = info.emblem, !emblem.isEmpty {
                self.selectedEmblem = emblem
            }
            if let accent = info.accentColor, !accent.isEmpty {
                self.selectedAccentHex = accent
            }
            self.needsSetup = !info.setupComplete
            self.startupError = nil

            if info.setupComplete {
                if session == nil, let key = hubProcess.localKey {
                    _ = try? await client.localSignIn(localKey: key)
                }
                self.session = try? await client.currentSession()
                await refreshDashboardData()
            }
        } catch {
            self.startupError = error.localizedDescription
        }
    }

    func refreshDashboardData() async {
        async let apps = try? client.listApps()
        async let ts = try? client.tailscaleStatus()
        async let appStorage = try? client.appStorageSettings()
        async let settings = try? client.backupSettings()
        async let backupList = try? client.listBackups()
        async let hubStats = try? client.stats()

        if let apps = await apps { self.installedApps = apps }
        self.tailscale = await ts
        self.appStorageSettings = await appStorage
        self.backupSettings = await settings
        self.backups = await backupList
        self.stats = await hubStats
    }

    // MARK: - Setup actions

    func submitWelcome() async throws {
        let trimmedName = adminName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedName.isEmpty else {
            throw HubAPIError.server(status: 400, message: "Enter your name to continue.")
        }
        let code = hubProcess.setupCode ?? manualSetupCode.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !code.isEmpty else {
            throw HubAPIError.server(status: 400, message: "Enter the setup code to continue.")
        }

        let homeName = effectiveHomesteadName
        _ = try await client.completeSetup(setupCode: code, displayName: trimmedName, homesteadName: homeName)
        _ = try? await client.updateHomestead(
            displayName: homeName,
            emblem: selectedEmblem,
            accentColor: selectedAccentHex
        )
        self.homestead = try await client.getHomestead()
        self.session = try await client.currentSession()
        self.needsSetup = false
        self.setupStep = .apps
        await loadStarterApps()
    }

    func saveAppWish(_ title: String) async throws {
        let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        try await client.createAppWish(title: trimmed)
        withAnimation(.spring(response: 0.34, dampingFraction: 0.8)) {
            if !appWishes.contains(trimmed) {
                appWishes.insert(trimmed, at: 0)
            }
        }
        Haptics.tap(.levelChange)
    }

    func restoreFromBackup(fileURL: URL, recoveryKey: String, setupCodeOverride: String? = nil) async throws {
        let trimmedOverride = setupCodeOverride?.trimmingCharacters(in: .whitespacesAndNewlines)
        let code: String
        if let trimmedOverride, !trimmedOverride.isEmpty {
            code = trimmedOverride
        } else {
            code = hubProcess.setupCode ?? manualSetupCode.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        try await client.restoreBackup(fileURL: fileURL, setupCode: code, recoveryKey: recoveryKey)
        self.pendingRestoreFileURL = nil
        if let key = hubProcess.localKey {
            _ = try? await client.localSignIn(localKey: key)
        }
        await refreshCoreState()
    }

    func loadStarterApps() async {
        async let apps = try? client.listApps()
        async let cat = client.listCatalog()
        if let apps = await apps { self.installedApps = apps }
        self.catalog = await cat
    }

    func installApp(_ item: CatalogItem) async throws {
        installingAppIDs.insert(item.id)
        defer { installingAppIDs.remove(item.id) }
        try await client.installCatalogItem(item)
        if let apps = try? await client.listApps() {
            self.installedApps = apps
        }
        Haptics.tap(.levelChange)
    }

    func ensureAdminInvite() async -> InviteResponse? {
        if let existing = adminInvite { return existing }
        if let principal = session?.principal {
            adminInvite = try? await client.createInvite(person: principal)
        }
        return adminInvite
    }

    func prepareAssistantStep() async {
        stopPhonePolling()
        self.agentHarnesses = try? await client.agentHarnesses()
    }

    func startChatGptSignIn(forceConsent: Bool = false) async throws {
        stopAgentAuthPolling()
        isConnectingChatGPT = true
        do {
            let started = try await client.startChatGptSignIn(forceConsent: forceConsent)
            let authURL = URL(string: started.authorizeURL)
            self.chatGPTAuthURL = authURL
            if let authURL {
                NSWorkspace.shared.open(authURL)
            }
            let attemptID = started.attemptID
            agentAuthPollTask = Task { [weak self] in
                while !Task.isCancelled {
                    try? await Task.sleep(for: .milliseconds(1500))
                    guard let self, !Task.isCancelled else { break }
                    guard let st = try? await self.client.chatGptSignInStatus() else { continue }
                    if st.attempt?.attemptID == attemptID {
                        if st.attempt?.state == "completed" {
                            self.isConnectingChatGPT = false
                            self.chatGPTAuthURL = nil
                            self.agentHarnesses = try? await self.client.agentHarnesses()
                            Haptics.tap(.levelChange)
                            break
                        } else if st.attempt?.state == "failed" {
                            self.isConnectingChatGPT = false
                            self.chatGPTAuthURL = nil
                            break
                        }
                    }
                }
            }
        } catch {
            isConnectingChatGPT = false
            chatGPTAuthURL = nil
            throw error
        }
    }

    func selectDefaultAgent(_ agentID: String) async throws {
        self.agentHarnesses = try await client.setDefaultAgent(agentID)
        Haptics.tap(.levelChange)
    }

    func stopAgentAuthPolling() {
        agentAuthPollTask?.cancel()
        agentAuthPollTask = nil
        isConnectingChatGPT = false
    }

    func preparePhoneStep() async {
        stopAgentAuthPolling()
        self.homestead = (try? await client.getHomestead()) ?? self.homestead
        self.tailscale = try? await client.tailscaleStatus()

        if let baseline = try? await client.onboardingEvents() {
            self.baselineSessionIDs = Set((baseline.recentSessions ?? []).map(\.id))
        }

        _ = await ensureAdminInvite()
        startPhonePolling()
    }

    func startPhonePolling() {
        stopPhonePolling()
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(2))
                guard let self, !Task.isCancelled else { break }
                if let ev = try? await self.client.onboardingEvents(),
                   let newSession = (ev.recentSessions ?? []).first(where: { !self.baselineSessionIDs.contains($0.id) }) {
                    let deviceName = newSession.displayName ?? "Your device"
                    withAnimation(.spring(response: 0.4, dampingFraction: 0.8)) {
                        self.phoneConnectedDevice = deviceName
                    }
                    Haptics.tap(.levelChange)
                    self.sendNotification(
                        title: "Device Connected",
                        body: "\(deviceName) is now connected to your Homestead."
                    )
                    break
                }
            }
        }
    }

    func stopPhonePolling() {
        pollTask?.cancel()
        pollTask = nil
    }

    func enableTailscale() async throws {
        try await client.enableTailscale()
        self.homestead = try await client.getHomestead()
        self.tailscale = try? await client.tailscaleStatus()
        self.adminInvite = nil
        _ = await ensureAdminInvite()
    }

    func prepareBackupsStep() async {
        stopPhonePolling()
        let settings = try? await client.backupSettings()
        self.backupSettings = settings
        self.backups = try? await client.listBackups()
        if recoveryKey == nil, settings?.recoveryKeySet == false {
            self.recoveryKey = try? await client.createRecoveryKey()
        }
    }

    func chooseAppsFolder(path: String) async throws {
        let updated = try await client.updateAppStorageSettings(folder: path)
        self.appStorageSettings = updated
    }

    func chooseBackupFolder(path: String, label: String) async throws {
        backupStatusMessage = "Saving \(label)…"
        let updated = try await client.updateBackupSettings(folder: path, enabled: true)
        self.backupSettings = updated
        if updated.recoveryKeySet {
            try await runBackupNow()
            if let res = try? await client.verifyBackup(recoveryKey: recoveryKey), res.ok {
                self.lastVerifyResult = res
                backupStatusMessage = "First encrypted backup verified in \(label)."
            } else {
                backupStatusMessage = "Backing up to \(label). First encrypted backup complete."
            }
        } else {
            backupStatusMessage = "Backup folder set to \(label)."
        }
    }

    func runBackupNow() async throws {
        isBackingUp = true
        backupStatusMessage = "Backing up…"
        defer { isBackingUp = false }
        do {
            try await client.runBackupNow()
            self.backups = try? await client.listBackups()
            backupStatusMessage = "Encrypted backup complete."
            Haptics.tap(.levelChange)
        } catch {
            backupStatusMessage = nil
            sendNotification(title: "Backup Failed", body: error.localizedDescription)
            throw error
        }
    }

    func verifyLatestBackup(recoveryKey: String? = nil) async throws {
        isVerifyingBackup = true
        defer { isVerifyingBackup = false }
        let res = try await client.verifyBackup(recoveryKey: recoveryKey)
        self.lastVerifyResult = res
        Haptics.tap(res.ok ? .levelChange : .generic)
    }

    func toggleLaunchAtLogin(_ enabled: Bool) {
        do {
            try HubProcess.setLaunchAtLogin(enabled)
            launchAtLogin = enabled
        } catch {
            launchAtLogin = HubProcess.launchAtLoginEnabled
        }
    }

    func openWebConsole(route: String? = nil) {
        NSWorkspace.shared.open(hubProcess.consoleURL(route: route))
    }

    // MARK: - Notifications

    private func requestNotificationPermissionIfBundled() {
        guard isBundledApp else { return }
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { _, _ in }
    }

    func sendNotification(title: String, body: String) {
        guard notificationsEnabled, isBundledApp else { return }
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = .default
        let request = UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)
        UNUserNotificationCenter.current().add(request)
    }

    public func shutdown() {
        stopPhonePolling()
        stopAgentAuthPolling()
        networkRefreshTask?.cancel()
        if observersEnabled {
            pathMonitor.cancel()
        }
        if let wakeObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(wakeObserver)
        }
        hubProcess.stop()
    }
}
