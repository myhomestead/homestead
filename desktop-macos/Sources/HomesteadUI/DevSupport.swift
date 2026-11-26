import Foundation

// MARK: - Hub API Protocol

public protocol HubAPI: Sendable {
    func getHomestead() async throws -> HomesteadInfo
    func completeSetup(setupCode: String, displayName: String, homesteadName: String) async throws -> IssuedToken
    func updateHomestead(displayName: String?, emblem: String?, accentColor: String?) async throws -> HomesteadInfo
    func createAppWish(title: String) async throws
    func localSignIn(localKey: String) async throws -> IssuedToken
    func currentSession() async throws -> CurrentSession
    func restoreBackup(fileURL: URL, setupCode: String, recoveryKey: String) async throws
    func listApps() async throws -> [InstalledApp]
    func listCatalog() async -> [CatalogItem]
    func installCatalogItem(_ item: CatalogItem) async throws
    func createInvite(person: String) async throws -> InviteResponse
    func createPerson(displayName: String, role: String) async throws -> PersonRecord
    func onboardingEvents() async throws -> OnboardingEvents
    func tailscaleStatus() async throws -> TailscaleStatus
    func enableTailscale() async throws
    func connectSharedFrontDoor(uri: String, name: String) async throws
    func backupSettings() async throws -> BackupSettings
    func createRecoveryKey() async throws -> String
    func updateBackupSettings(folder: String?, enabled: Bool) async throws -> BackupSettings
    func appStorageSettings() async throws -> AppStorageSettings
    func updateAppStorageSettings(folder: String) async throws -> AppStorageSettings
    func runBackupNow() async throws
    func listBackups() async throws -> BackupListResponse
    func verifyBackup(recoveryKey: String?) async throws -> BackupVerifyResponse
    func stats() async throws -> HomesteadStats
    func agentHarnesses() async throws -> AgentHarnessesStatus
    func setDefaultAgent(_ agentID: String) async throws -> AgentHarnessesStatus
    func startChatGptSignIn(forceConsent: Bool) async throws -> ChatGptSignInStart
    func chatGptSignInStatus() async throws -> ChatGptSignInStatus
}

public extension HubAPI {
    func completeSetup(setupCode: String, displayName: String) async throws -> IssuedToken {
        try await completeSetup(setupCode: setupCode, displayName: displayName, homesteadName: "Homestead")
    }
}

// MARK: - Developer Launch Options

/// Parses CLI flags and environment variables for fast local UI iteration:
/// - `--mock` / `HOMESTEAD_MOCK=1`: Run against an in-memory `MockHubClient` without spawning `homestead-hub`.
/// - `--mock-state=<running|setup|error|starting|backingUp|phoneConnected|localOnly>`
/// - `--open-setup` / `HOMESTEAD_OPEN_SETUP=1`: Open the Setup Assistant window immediately.
/// - `--step=<welcome|apps|phone|backups>` / `HOMESTEAD_SETUP_STEP=...`: Jump straight to a setup step.
/// - `--open-logs` / `HOMESTEAD_OPEN_LOGS=1`: Open the Hub Logs window immediately.
public struct DevLaunchOptions: Equatable, Sendable {
    public enum MockPreset: String, Equatable, Sendable {
        case running
        case setup
        case error
        case starting
        case backingUp
        case phoneConnected
        case localOnly
    }

    public var mockMode: Bool
    public var mockState: MockPreset
    public var openSetupOnLaunch: Bool
    public var initialSetupStep: SetupStep?
    public var openLogsOnLaunch: Bool

    public init(
        mockMode: Bool = false,
        mockState: MockPreset = .running,
        openSetupOnLaunch: Bool = false,
        initialSetupStep: SetupStep? = nil,
        openLogsOnLaunch: Bool = false
    ) {
        self.mockMode = mockMode
        self.mockState = mockState
        self.openSetupOnLaunch = openSetupOnLaunch
        self.initialSetupStep = initialSetupStep
        self.openLogsOnLaunch = openLogsOnLaunch
    }

    public static func current() -> DevLaunchOptions {
        parse(
            arguments: ProcessInfo.processInfo.arguments,
            environment: ProcessInfo.processInfo.environment
        )
    }

    public static func parse(arguments: [String], environment: [String: String]) -> DevLaunchOptions {
        var opts = DevLaunchOptions()

        if environment["HOMESTEAD_MOCK"] == "1" || arguments.contains("--mock") {
            opts.mockMode = true
        }
        if environment["HOMESTEAD_OPEN_SETUP"] == "1" || arguments.contains("--open-setup") {
            opts.openSetupOnLaunch = true
        }
        if environment["HOMESTEAD_OPEN_LOGS"] == "1" || arguments.contains("--open-logs") {
            opts.openLogsOnLaunch = true
        }

        if let rawState = optionValue(flag: "--mock-state", in: arguments) ?? environment["HOMESTEAD_MOCK_STATE"],
           let preset = MockPreset(rawValue: rawState) {
            opts.mockState = preset
            opts.mockMode = true
        }

        if let rawStep = optionValue(flag: "--step", in: arguments) ?? environment["HOMESTEAD_SETUP_STEP"],
           let step = SetupStep(cliName: rawStep) {
            opts.initialSetupStep = step
            opts.openSetupOnLaunch = true
        }

        return opts
    }

    private static func optionValue(flag: String, in arguments: [String]) -> String? {
        let prefix = "\(flag)="
        for (idx, arg) in arguments.enumerated() {
            if arg.hasPrefix(prefix) {
                return String(arg.dropFirst(prefix.count))
            }
            if arg == flag, idx + 1 < arguments.count {
                return arguments[idx + 1]
            }
        }
        return nil
    }
}

// MARK: - Mock Hub Client (Previews, Tests & --mock dev mode)

public actor MockHubClient: HubAPI {
    public var homestead: HomesteadInfo
    public var session: CurrentSession?
    public var installedApps: [InstalledApp]
    public var catalog: [CatalogItem]
    public var invite: InviteResponse
    public var onboarding: OnboardingEvents
    public var tailscale: TailscaleStatus
    public var appStorageSettingsValue: AppStorageSettings
    public var backupSettingsValue: BackupSettings
    public var backupsValue: BackupListResponse
    public var verifyResponse: BackupVerifyResponse
    public var statsValue: HomesteadStats
    public var generatedRecoveryKey: String
    public var agentHarnessesValue: AgentHarnessesStatus
    public var chatGptStatusValue: ChatGptSignInStatus

    public var failGetHomestead: Error?
    public var failCompleteSetup: Error?
    public var failInstallApp: Error?
    public var failBackupNow: Error?
    public var failVerifyBackup: Error?

    public private(set) var completedSetupDisplayName: String?
    public private(set) var completedSetupHomesteadName: String?
    public private(set) var savedAppWishes: [String] = []
    public private(set) var backupNowCount = 0
    public private(set) var installedCatalogIDs: [String] = []
    public private(set) var createdPeople: [(name: String, role: String)] = []

    public init(
        homestead: HomesteadInfo = MockFixtures.homesteadRunning,
        session: CurrentSession? = MockFixtures.adminSession,
        installedApps: [InstalledApp] = MockFixtures.installedApps,
        catalog: [CatalogItem] = MockFixtures.catalog,
        invite: InviteResponse = MockFixtures.lanInvite,
        onboarding: OnboardingEvents = OnboardingEvents(recentSessions: [], invites: []),
        tailscale: TailscaleStatus = TailscaleStatus(active: false, running: true, origin: "https://alex-mac.tail1234.ts.net"),
        appStorageSettings: AppStorageSettings = MockFixtures.appStorageSettings,
        backupSettings: BackupSettings = MockFixtures.backupSettings,
        backups: BackupListResponse = MockFixtures.backups,
        verifyResponse: BackupVerifyResponse = BackupVerifyResponse(
            ok: true,
            backupName: "homestead-2026-11-24.hsbackup",
            sizeBytes: 4_820_192,
            decryptedOK: true,
            detail: "Verified latest backup (4.8 MB)."
        ),
        stats: HomesteadStats = HomesteadStats(apps: 3, openProposals: 0, files: 18),
        generatedRecoveryKey: String = "HOME-7K4P-9X2M-Q8VN-3T6R",
        agentHarnesses: AgentHarnessesStatus = MockFixtures.agentHarnessesDisconnected,
        chatGptStatus: ChatGptSignInStatus = ChatGptSignInStatus(connected: false, sharingEnabled: false, attempt: nil)
    ) {
        self.homestead = homestead
        self.session = session
        self.installedApps = installedApps
        self.catalog = catalog
        self.invite = invite
        self.onboarding = onboarding
        self.tailscale = tailscale
        self.appStorageSettingsValue = appStorageSettings
        self.backupSettingsValue = backupSettings
        self.backupsValue = backups
        self.verifyResponse = verifyResponse
        self.statsValue = stats
        self.generatedRecoveryKey = generatedRecoveryKey
        self.agentHarnessesValue = agentHarnesses
        self.chatGptStatusValue = chatGptStatus
    }

    public func setHomestead(_ value: HomesteadInfo) { self.homestead = value }
    public func setBackupSettings(_ value: BackupSettings) { self.backupSettingsValue = value }
    public func setFailGetHomestead(_ error: Error?) { self.failGetHomestead = error }
    public func setFailCompleteSetup(_ error: Error?) { self.failCompleteSetup = error }
    public func setFailBackupNow(_ error: Error?) { self.failBackupNow = error }

    public func getHomestead() async throws -> HomesteadInfo {
        if let err = failGetHomestead { throw err }
        return homestead
    }

    public func completeSetup(setupCode: String, displayName: String, homesteadName: String) async throws -> IssuedToken {
        if let err = failCompleteSetup { throw err }
        completedSetupDisplayName = displayName
        completedSetupHomesteadName = homesteadName
        homestead = HomesteadInfo(
            displayName: homesteadName.isEmpty ? (homestead.displayName ?? "Homestead") : homesteadName,
            emblem: homestead.emblem,
            accentColor: homestead.accentColor,
            setupComplete: true,
            remoteAccess: homestead.remoteAccess,
            lanOrigin: homestead.lanOrigin,
            lanIPOrigin: homestead.lanIPOrigin,
            lanIP: homestead.lanIP,
            tailscaleOrigin: homestead.tailscaleOrigin
        )
        let id = HubClient.idFromName(displayName)
        session = CurrentSession(principal: "people/\(id)", displayName: displayName, role: "admin")
        return IssuedToken(token: "mock-token-\(id)", principal: "people/\(id)")
    }

    public func updateHomestead(displayName: String?, emblem: String?, accentColor: String?) async throws -> HomesteadInfo {
        homestead = HomesteadInfo(
            displayName: displayName ?? homestead.displayName,
            emblem: emblem ?? homestead.emblem,
            accentColor: accentColor ?? homestead.accentColor,
            setupComplete: homestead.setupComplete,
            remoteAccess: homestead.remoteAccess,
            lanOrigin: homestead.lanOrigin,
            lanIPOrigin: homestead.lanIPOrigin,
            lanIP: homestead.lanIP,
            tailscaleOrigin: homestead.tailscaleOrigin
        )
        return homestead
    }

    public func createAppWish(title: String) async throws {
        savedAppWishes.append(title)
    }

    public func localSignIn(localKey: String) async throws -> IssuedToken {
        let principal = session?.principal ?? "people/alex"
        return IssuedToken(token: "mock-local-token", principal: principal)
    }

    public func currentSession() async throws -> CurrentSession {
        guard let session else {
            throw HubAPIError.server(status: 401, message: "Not signed in.")
        }
        return session
    }

    public func restoreBackup(fileURL: URL, setupCode: String, recoveryKey: String) async throws {
        homestead = MockFixtures.homesteadRunning
        session = MockFixtures.adminSession
    }

    public func listApps() async throws -> [InstalledApp] {
        installedApps
    }

    public func listCatalog() async -> [CatalogItem] {
        catalog
    }

    public func installCatalogItem(_ item: CatalogItem) async throws {
        if let err = failInstallApp { throw err }
        installedCatalogIDs.append(item.id)
        if !installedApps.contains(where: { $0.id == item.id }) {
            installedApps.append(
                InstalledApp(
                    id: item.id,
                    displayName: item.displayName,
                    description: item.summary,
                    hasPages: true,
                    url: "http://localhost:8787/apps/\(item.id)/"
                )
            )
        }
    }

    public func createInvite(person: String) async throws -> InviteResponse {
        InviteResponse(
            id: invite.id,
            person: person,
            inviteLink: invite.inviteLink,
            phonesCanReach: invite.phonesCanReach,
            lanInviteLink: invite.lanInviteLink,
            lanIPInviteLink: invite.lanIPInviteLink,
            maxDevices: invite.maxDevices
        )
    }

    public func createPerson(displayName: String, role: String) async throws -> PersonRecord {
        createdPeople.append((name: displayName, role: role))
        return PersonRecord(id: HubClient.idFromName(displayName), displayName: displayName, role: role)
    }

    public func onboardingEvents() async throws -> OnboardingEvents {
        onboarding
    }

    public func tailscaleStatus() async throws -> TailscaleStatus {
        tailscale
    }

    public func enableTailscale() async throws {
        let origin = tailscale.origin ?? "https://alex-mac.tail1234.ts.net"
        tailscale = TailscaleStatus(active: true, running: true, origin: origin)
        homestead = HomesteadInfo(
            displayName: homestead.displayName,
            setupComplete: homestead.setupComplete,
            remoteAccess: "tailscale",
            lanOrigin: homestead.lanOrigin,
            lanIPOrigin: homestead.lanIPOrigin,
            lanIP: homestead.lanIP,
            tailscaleOrigin: origin
        )
        invite = InviteResponse(
            id: invite.id,
            person: invite.person,
            inviteLink: "\(origin)/i/inv_mock#secret",
            phonesCanReach: true,
            lanInviteLink: invite.lanInviteLink,
            lanIPInviteLink: invite.lanIPInviteLink,
            maxDevices: invite.maxDevices
        )
    }

    public func connectSharedFrontDoor(uri: String, name: String) async throws {
        homestead = HomesteadInfo(
            displayName: homestead.displayName,
            setupComplete: homestead.setupComplete,
            remoteAccess: "shared",
            lanOrigin: homestead.lanOrigin,
            lanIPOrigin: homestead.lanIPOrigin,
            lanIP: homestead.lanIP,
            tailscaleOrigin: homestead.tailscaleOrigin
        )
    }

    public func backupSettings() async throws -> BackupSettings {
        backupSettingsValue
    }

    public func appStorageSettings() async throws -> AppStorageSettings {
        appStorageSettingsValue
    }

    public func updateAppStorageSettings(folder: String) async throws -> AppStorageSettings {
        let trimmed = folder.trimmingCharacters(in: .whitespacesAndNewlines)
        let effective = trimmed.isEmpty ? appStorageSettingsValue.defaultFolder : trimmed
        appStorageSettingsValue = AppStorageSettings(
            folder: effective,
            defaultFolder: appStorageSettingsValue.defaultFolder,
            isCustom: !trimmed.isEmpty,
            skills: appStorageSettingsValue.skills
        )
        return appStorageSettingsValue
    }

    public func createRecoveryKey() async throws -> String {
        backupSettingsValue = BackupSettings(
            enabled: backupSettingsValue.enabled,
            folder: backupSettingsValue.folder,
            recoveryKeySet: true,
            suggestedFolders: backupSettingsValue.suggestedFolders
        )
        return generatedRecoveryKey
    }

    public func updateBackupSettings(folder: String?, enabled: Bool) async throws -> BackupSettings {
        backupSettingsValue = BackupSettings(
            enabled: enabled,
            folder: folder ?? backupSettingsValue.folder,
            recoveryKeySet: backupSettingsValue.recoveryKeySet,
            suggestedFolders: backupSettingsValue.suggestedFolders
        )
        return backupSettingsValue
    }

    public func runBackupNow() async throws {
        if let err = failBackupNow { throw err }
        backupNowCount += 1
        let nowISO = ISO8601DateFormatter().string(from: Date())
        let entry = BackupFileEntry(
            name: "homestead-latest.hsbackup",
            path: "\(backupSettingsValue.folder)/homestead-latest.hsbackup",
            createTime: nowISO,
            homestead: homestead.displayName,
            sizeBytes: 5_120_000
        )
        backupsValue = BackupListResponse(
            results: [entry] + backupsValue.results,
            folder: backupSettingsValue.folder,
            lastBackupTime: nowISO
        )
    }

    public func listBackups() async throws -> BackupListResponse {
        backupsValue
    }

    public func verifyBackup(recoveryKey: String?) async throws -> BackupVerifyResponse {
        if let err = failVerifyBackup { throw err }
        return verifyResponse
    }

    public func stats() async throws -> HomesteadStats {
        statsValue
    }

    public func agentHarnesses() async throws -> AgentHarnessesStatus {
        agentHarnessesValue
    }

    public func setDefaultAgent(_ agentID: String) async throws -> AgentHarnessesStatus {
        agentHarnessesValue = AgentHarnessesStatus(
            defaultAgent: agentID,
            mcpURL: agentHarnessesValue.mcpURL,
            connectedMCPCount: agentHarnessesValue.connectedMCPCount,
            harnesses: agentHarnessesValue.harnesses
        )
        return agentHarnessesValue
    }

    public func startChatGptSignIn(forceConsent: Bool) async throws -> ChatGptSignInStart {
        let attempt = ChatGptSignInAttempt(
            attemptID: "siwc_mock",
            state: "completed",
            error: nil,
            email: "alex@example.com",
            sharingEnabled: true
        )
        chatGptStatusValue = ChatGptSignInStatus(connected: true, sharingEnabled: true, attempt: attempt)
        agentHarnessesValue = MockFixtures.agentHarnessesConnected
        return ChatGptSignInStart(
            attemptID: "siwc_mock",
            authorizeURL: "https://auth.openai.com/api/accounts/authorize?mock=1"
        )
    }

    public func chatGptSignInStatus() async throws -> ChatGptSignInStatus {
        chatGptStatusValue
    }
}

// MARK: - Preview Fixtures

public enum MockFixtures {
    public static let homesteadRunning = HomesteadInfo(
        displayName: "Ellis Homestead",
        setupComplete: true,
        remoteAccess: "local",
        lanOrigin: "http://ellis.local:8787",
        lanIPOrigin: "http://192.168.1.42:8787",
        lanIP: "192.168.1.42",
        tailscaleOrigin: nil
    )

    public static let homesteadNeedsSetup = HomesteadInfo(
        displayName: nil,
        setupComplete: false,
        remoteAccess: "local",
        lanOrigin: "http://ellis.local:8787",
        lanIPOrigin: "http://192.168.1.42:8787",
        lanIP: "192.168.1.42",
        tailscaleOrigin: nil
    )

    public static let homesteadLocalOnly = HomesteadInfo(
        displayName: "Ellis Homestead",
        setupComplete: true,
        remoteAccess: "local",
        lanOrigin: nil,
        lanIPOrigin: nil,
        lanIP: nil,
        tailscaleOrigin: nil
    )

    public static let adminSession = CurrentSession(
        principal: "people/alex",
        displayName: "Alex",
        role: "admin"
    )

    public static let installedApps: [InstalledApp] = [
        InstalledApp(id: "grocery-list", displayName: "Grocery List", description: "Shared household groceries", hasPages: true, url: "http://localhost:8787/apps/grocery-list/"),
        InstalledApp(id: "recipes", displayName: "Recipes", description: "Family recipe box", hasPages: true, url: "http://localhost:8787/apps/recipes/"),
        InstalledApp(id: "receipts", displayName: "Receipts", description: "Track household purchases", hasPages: true, url: "http://localhost:8787/apps/receipts/"),
    ]

    public static let catalog: [CatalogItem] = [
        CatalogItem(id: "grocery-list", displayName: "Grocery List", summary: "Shared shopping list synced across every phone.", isNative: false, externalURL: nil, isFallbackExample: false),
        CatalogItem(id: "recipes", displayName: "Recipes", summary: "Save and scale family recipes with ingredients linked to groceries.", isNative: false, externalURL: nil, isFallbackExample: false),
        CatalogItem(id: "receipts", displayName: "Receipts", summary: "Snap receipts and keep household spending organized.", isNative: false, externalURL: nil, isFallbackExample: false),
        CatalogItem(id: "documents", displayName: "Documents", summary: "Private family document vault for warranties and records.", isNative: false, externalURL: nil, isFallbackExample: false),
    ]

    public static let lanInvite = InviteResponse(
        id: "inv_demo",
        person: "people/alex",
        inviteLink: "http://localhost:8787/i/inv_demo#token",
        phonesCanReach: false,
        lanInviteLink: "http://ellis.local:8787/i/inv_demo#token",
        lanIPInviteLink: "http://192.168.1.42:8787/i/inv_demo#token",
        maxDevices: 5
    )

    public static let localOnlyInvite = InviteResponse(
        id: "inv_local",
        person: "people/alex",
        inviteLink: "http://localhost:8787/i/inv_local#token",
        phonesCanReach: false,
        lanInviteLink: nil,
        lanIPInviteLink: nil,
        maxDevices: 5
    )

    public static let appStorageSettings = AppStorageSettings(
        folder: "/Users/alex/Homestead Apps",
        defaultFolder: "/Users/alex/Homestead Apps",
        isCustom: false,
        skills: [
            "homestead-build-app",
            "homestead-edit-app",
            "homestead-handlers-and-ai",
            "homestead-mesh-schemas",
        ]
    )

    public static let backupSettings = BackupSettings(
        enabled: true,
        folder: "/Users/alex/Library/Mobile Documents/com~apple~CloudDocs/Homestead Backups",
        recoveryKeySet: true,
        suggestedFolders: [
            SuggestedFolder(name: "iCloud Drive", path: "/Users/alex/Library/Mobile Documents/com~apple~CloudDocs/Homestead Backups"),
            SuggestedFolder(name: "Documents", path: "/Users/alex/Documents/Homestead Backups"),
        ]
    )

    public static let backups = BackupListResponse(
        results: [
            BackupFileEntry(
                name: "homestead-2026-11-24.hsbackup",
                path: "/Users/alex/Documents/Homestead Backups/homestead-2026-11-24.hsbackup",
                createTime: ISO8601DateFormatter().string(from: Date().addingTimeInterval(-3600 * 3)),
                homestead: "Ellis Homestead",
                sizeBytes: 4_820_192
            ),
        ],
        folder: "/Users/alex/Documents/Homestead Backups",
        lastBackupTime: ISO8601DateFormatter().string(from: Date().addingTimeInterval(-3600 * 3))
    )

    public static let agentHarnessesDisconnected = AgentHarnessesStatus(
        defaultAgent: nil,
        mcpURL: "http://localhost:8787/mcp",
        connectedMCPCount: 0,
        harnesses: [
            AgentHarnessItem(
                id: "chatgpt",
                displayName: "ChatGPT",
                runnable: false,
                installed: false,
                connected: false,
                sharingEnabled: false,
                email: nil,
                version: nil
            ),
            AgentHarnessItem(
                id: "codex",
                displayName: "OpenAI Codex",
                runnable: false,
                installed: false,
                connected: nil,
                sharingEnabled: nil,
                email: nil,
                version: nil
            ),
            AgentHarnessItem(
                id: "gemini",
                displayName: "Google Gemini CLI",
                runnable: false,
                installed: false,
                connected: nil,
                sharingEnabled: nil,
                email: nil,
                version: nil
            ),
        ]
    )

    public static let agentHarnessesConnected = AgentHarnessesStatus(
        defaultAgent: "chatgpt",
        mcpURL: "http://localhost:8787/mcp",
        connectedMCPCount: 0,
        harnesses: [
            AgentHarnessItem(
                id: "chatgpt",
                displayName: "ChatGPT",
                runnable: true,
                installed: true,
                connected: true,
                sharingEnabled: true,
                email: "alex@example.com",
                version: nil
            ),
        ]
    )

    public static let sampleLogs: [String] = [
        "[09:00:01] Started homestead-hub on 0.0.0.0:8787.",
        "[09:00:01] Listening on http://0.0.0.0:8787 (LAN: http://192.168.1.42:8787)",
        "[09:00:02] Loaded 3 installed apps (grocery-list, recipes, receipts)",
        "[09:04:18] WARN: mDNS responder took 420ms to advertise ellis.local",
        "[09:12:45] Completed encrypted backup (4.8 MB)",
    ]
}

// MARK: - AppState Preview & Launch Presets

@MainActor
public extension AppState {
    enum PreviewPreset {
        case running
        case starting
        case error(String = "Could not find the homestead-hub binary.")
        case needsSetup(step: SetupStep = .welcome)
        case backingUp
        case phoneConnected
        case localOnly
    }

    static func preview(_ preset: PreviewPreset = .running) -> AppState {
        let mock = MockHubClient()
        let state = AppState(client: mock, hubProcess: HubProcess(), startObservers: false)
        state.isStarting = false
        state.hubLogs = MockFixtures.sampleLogs
        state.homestead = MockFixtures.homesteadRunning
        state.session = MockFixtures.adminSession
        state.installedApps = MockFixtures.installedApps
        state.catalog = MockFixtures.catalog
        state.stats = HomesteadStats(apps: 3, openProposals: 0, files: 18)
        state.adminInvite = MockFixtures.lanInvite
        state.tailscale = TailscaleStatus(active: false, running: true, origin: "https://alex-mac.tail1234.ts.net")
        state.appStorageSettings = MockFixtures.appStorageSettings
        state.backupSettings = MockFixtures.backupSettings
        state.backups = MockFixtures.backups
        state.agentHarnesses = MockFixtures.agentHarnessesDisconnected
        state.adminName = "Alex"

        switch preset {
        case .running:
            state.needsSetup = false
        case .starting:
            state.isStarting = true
            state.homestead = nil
        case .error(let msg):
            state.startupError = msg
        case .needsSetup(let step):
            state.needsSetup = (step == .welcome)
            state.setupOpenedExplicitly = true
            state.setupStep = step
            state.homestead = (step == .welcome) ? MockFixtures.homesteadNeedsSetup : MockFixtures.homesteadRunning
            if step == .welcome {
                state.installedApps = []
                state.manualSetupCode = "DEMO-CODE"
            }
            if step == .backups {
                state.recoveryKey = "HOME-7K4P-9X2M-Q8VN-3T6R"
                state.backupSettings = BackupSettings(
                    enabled: false,
                    folder: "",
                    recoveryKeySet: false,
                    suggestedFolders: MockFixtures.backupSettings.suggestedFolders
                )
            }
        case .backingUp:
            state.needsSetup = false
            state.isBackingUp = true
            state.backupStatusMessage = "Backing up…"
        case .phoneConnected:
            state.needsSetup = false
            state.setupOpenedExplicitly = true
            state.setupStep = .phone
            state.phoneConnectedDevice = "Alex's iPhone"
        case .localOnly:
            state.needsSetup = false
            state.setupOpenedExplicitly = true
            state.setupStep = .phone
            state.homestead = MockFixtures.homesteadLocalOnly
            state.adminInvite = MockFixtures.localOnlyInvite
        }

        return state
    }

    static func configuredForLaunch(_ options: DevLaunchOptions = .current()) -> AppState {
        if options.mockMode {
            let preset: PreviewPreset
            if let step = options.initialSetupStep {
                preset = .needsSetup(step: step)
            } else {
                switch options.mockState {
                case .running: preset = .running
                case .setup: preset = .needsSetup(step: .welcome)
                case .error: preset = .error("Simulated hub error (--mock-state=error).")
                case .starting: preset = .starting
                case .backingUp: preset = .backingUp
                case .phoneConnected: preset = .phoneConnected
                case .localOnly: preset = .localOnly
                }
            }
            return .preview(preset)
        }

        let state = AppState()
        if let step = options.initialSetupStep {
            state.setupStep = step
            state.setupOpenedExplicitly = true
        } else if options.openSetupOnLaunch {
            state.setupOpenedExplicitly = true
        }
        return state
    }
}
