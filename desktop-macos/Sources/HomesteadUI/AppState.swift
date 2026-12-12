import AppKit
import Foundation
import Network
import SwiftUI

@MainActor
public final class AppState: ObservableObject {
    public let hubProcess: HubProcess
    public let client: any HubAPI

    @Published public var isStarting = true
    @Published public var startupError: String?
    @Published public var homestead: HomesteadInfo?
    @Published public var session: CurrentSession?
    @Published public var needsSetup = false
    @Published public var justCompletedSetup = false

    @Published public var installedApps: [InstalledApp] = []
    @Published public var stats: HomesteadStats?
    @Published public var backupSettings: BackupSettings?
    @Published public var backups: BackupListResponse?
    @Published public var recoveryKey: String?
    @Published public var appStorageSettings: AppStorageSettings?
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
    @Published public var launchAtLogin = false

    private let observersEnabled: Bool
    private var wakeObserver: NSObjectProtocol?
    private let pathMonitor = NWPathMonitor()
    private let pathQueue = DispatchQueue(label: "dev.myhomestead.network-monitor")

    public init(
        hubProcess: HubProcess = HubProcess(),
        client: (any HubAPI)? = nil,
        startObservers: Bool = true
    ) {
        self.hubProcess = hubProcess
        let hubURL = URL(string: "http://localhost:\(hubProcess.listenPort)") ?? HubProcess.baseURL
        self.client = client ?? HubClient(baseURL: hubURL)
        self.observersEnabled = startObservers

        if startObservers {
            let savedKeepAwake = UserDefaults.standard.bool(forKey: "homestead.keepAwake")
            self.keepAwake = savedKeepAwake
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
        if let fd = homestead?.frontDoor?.origin, !fd.isEmpty { return fd }
        if let ts = homestead?.tailscaleOrigin, !ts.isEmpty { return ts }
        if let lan = homestead?.lanOrigin, !lan.isEmpty { return lan }
        return homestead?.origin ?? "http://localhost:\(hubProcess.listenPort)"
    }

    public var mcpURLString: String {
        let base = (bestReachableURLString ?? "http://localhost:\(hubProcess.listenPort)")
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        return "\(base)/mcp"
    }

    public var reachabilityLabel: String {
        if homestead?.frontDoor?.origin != nil {
            return "Front door"
        }
        if homestead?.tailscaleOrigin != nil {
            return "Tailscale"
        }
        if homestead?.lanOrigin != nil {
            return "Home Wi-Fi"
        }
        return "This Mac"
    }

    public var healthSummaryLine: String {
        if let _ = startupError { return "Needs attention" }
        if isStarting { return "Starting…" }
        if needsSetup { return "Ready for setup" }
        if isBackingUp { return "Backing up…" }
        let backupPart: String
        if let latest = backups?.results.first?.createTime {
            backupPart = "Backup \(Formatters.relativeDate(from: latest))"
        } else {
            backupPart = "\(installedApps.count) \(installedApps.count == 1 ? "app" : "apps")"
        }
        return "\(reachabilityLabel) · \(backupPart)"
    }

    public var workspaceFolderURL: URL {
        if let raw = appStorageSettings?.workspaceDir, !raw.isEmpty {
            return URL(fileURLWithPath: raw, isDirectory: true)
        }
        return hubProcess.workspaceDir
    }

    public var appsFolderURL: URL {
        if let raw = appStorageSettings?.appsDir, !raw.isEmpty {
            return URL(fileURLWithPath: raw, isDirectory: true)
        }
        return workspaceFolderURL.appendingPathComponent("apps", isDirectory: true)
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
                }
                return
            }
            try? await Task.sleep(for: .milliseconds(250))
        }

        startupError = "Homestead took too long to start. Open Hub Logs for details."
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
        async let appsTask = client.listApps()
        async let statsTask = client.stats()
        async let backupSettingsTask = client.backupSettings()
        async let backupsTask = client.listBackups()
        async let storageTask = client.appStorageSettings()

        if let apps = try? await appsTask { self.installedApps = apps }
        if let s = try? await statsTask { self.stats = s }
        if let bs = try? await backupSettingsTask { self.backupSettings = bs }
        if let bl = try? await backupsTask { self.backups = bl }
        if let st = try? await storageTask { self.appStorageSettings = st }
    }

    // MARK: - Quick Start Actions

    public func completeQuickSetup(
        displayName: String,
        homesteadName: String,
        starterAppIDs: [String],
        includeSampleData: Bool
    ) async throws {
        guard let code = hubProcess.setupCode, !code.isEmpty else {
            throw HubAPIError.server(status: 0, message: "Setup code is not ready yet. Try again in a moment.")
        }
        let cleanName = displayName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanName.isEmpty else {
            throw HubAPIError.server(status: 400, message: "Enter your name to get started.")
        }
        _ = try await client.completeSetup(
            setupCode: code,
            displayName: cleanName,
            homesteadName: homesteadName
        )
        for appID in starterAppIDs {
            try? await client.installRegistryApp(id: appID)
        }
        if includeSampleData && !starterAppIDs.isEmpty {
            try? await client.seedSampleData()
        }
        self.justCompletedSetup = true
        self.needsSetup = false
        await refreshDashboardData()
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

    public func revealHomesteadFolder() {
        let url = workspaceFolderURL
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        NSWorkspace.shared.open(url)
    }

    public func revealAppsFolder() {
        revealHomesteadFolder()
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
        hubProcess.stop()
        await boot()
    }

    public func shutdown() {
        pathMonitor.cancel()
        if let wakeObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(wakeObserver)
            self.wakeObserver = nil
        }
        hubProcess.stop()
    }
}
