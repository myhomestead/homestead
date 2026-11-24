import AppKit
import Foundation
import SwiftUI

enum SetupStep: Int, CaseIterable {
    case welcome = 0
    case apps = 1
    case phone = 2
    case backups = 3
}

@MainActor
final class AppState: ObservableObject {
    let hubProcess = HubProcess()
    let client = HubClient()

    @Published var isStarting = true
    @Published var startupError: String?
    @Published var homestead: HomesteadInfo?
    @Published var session: CurrentSession?
    @Published var needsSetup = false
    @Published var setupOpenedExplicitly = false

    // Setup flow
    @Published var setupStep: SetupStep = .welcome
    @Published var adminName: String = NSFullUserName().isEmpty ? "" : NSFullUserName()
    @Published var manualSetupCode: String = ""

    // Apps
    @Published var installedApps: [InstalledApp] = []
    @Published var catalog: [CatalogItem] = []
    @Published var installingAppIDs: Set<String> = []

    // Phone & network
    @Published var adminInvite: InviteResponse?
    @Published var phoneConnectedDevice: String?
    @Published var tailscale: TailscaleStatus?

    // Backups & recovery
    @Published var backupSettings: BackupSettings?
    @Published var recoveryKey: String?
    @Published var recoveryConfirmed = false
    @Published var backupStatusMessage: String?

    // Mac preferences
    @Published var keepAwake = false {
        didSet {
            hubProcess.setKeepAwake(keepAwake)
            UserDefaults.standard.set(keepAwake, forKey: "homestead.keepAwake")
        }
    }
    @Published var launchAtLogin = HubProcess.launchAtLoginEnabled

    private var pollTask: Task<Void, Never>?
    private var baselineSessionIDs: Set<String> = []

    var hasSetupCodeFromProcess: Bool {
        hubProcess.setupCode != nil
    }

    init() {
        self.keepAwake = UserDefaults.standard.bool(forKey: "homestead.keepAwake")
    }

    // MARK: - Boot

    func boot() async {
        isStarting = true
        startupError = nil

        // Check if a Homestead is already serving on 8787; otherwise start ours.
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
        isStarting = false
    }

    func refreshCoreState() async {
        do {
            let info = try await client.getHomestead()
            self.homestead = info
            self.needsSetup = !info.setupComplete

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
        async let backups = try? client.backupSettings()
        if let apps = await apps { self.installedApps = apps }
        self.tailscale = await ts
        self.backupSettings = await backups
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

        _ = try await client.completeSetup(setupCode: code, displayName: trimmedName)
        self.homestead = try await client.getHomestead()
        self.session = try await client.currentSession()
        self.needsSetup = false
        self.setupStep = .apps
        await loadStarterApps()
    }

    func restoreFromBackup(fileURL: URL, recoveryKey: String) async throws {
        let code = hubProcess.setupCode ?? manualSetupCode.trimmingCharacters(in: .whitespacesAndNewlines)
        try await client.restoreBackup(fileURL: fileURL, setupCode: code, recoveryKey: recoveryKey)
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
    }

    func preparePhoneStep() async {
        self.homestead = (try? await client.getHomestead()) ?? self.homestead
        self.tailscale = try? await client.tailscaleStatus()

        if let baseline = try? await client.onboardingEvents() {
            self.baselineSessionIDs = Set((baseline.recentSessions ?? []).map(\.id))
        }

        if adminInvite == nil, let principal = session?.principal {
            adminInvite = try? await client.createInvite(person: principal)
        }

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
                    self.phoneConnectedDevice = newSession.displayName ?? "Your device"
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
        if let principal = session?.principal {
            self.adminInvite = try? await client.createInvite(person: principal)
        }
    }

    func prepareBackupsStep() async {
        stopPhonePolling()
        let settings = try? await client.backupSettings()
        self.backupSettings = settings
        if recoveryKey == nil, settings?.recoveryKeySet == false {
            self.recoveryKey = try? await client.createRecoveryKey()
        }
    }

    func chooseBackupFolder(path: String, label: String) async throws {
        backupStatusMessage = "Saving \(label)…"
        let updated = try await client.updateBackupSettings(folder: path, enabled: true)
        self.backupSettings = updated
        if updated.recoveryKeySet {
            try await client.runBackupNow()
            backupStatusMessage = "Backing up to \(label). First encrypted backup complete."
        } else {
            backupStatusMessage = "Backup folder set to \(label)."
        }
    }

    func runBackupNow() async throws {
        backupStatusMessage = "Backing up…"
        try await client.runBackupNow()
        backupStatusMessage = "Encrypted backup complete."
    }

    func toggleLaunchAtLogin(_ enabled: Bool) {
        do {
            try HubProcess.setLaunchAtLogin(enabled)
            launchAtLogin = enabled
        } catch {
            launchAtLogin = HubProcess.launchAtLoginEnabled
        }
    }

    func openWebConsole() {
        NSWorkspace.shared.open(hubProcess.consoleURL)
    }

    func shutdown() {
        stopPhonePolling()
        hubProcess.stop()
    }
}
