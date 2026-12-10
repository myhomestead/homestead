import AppKit
import HomesteadUI
import SwiftUI

final class AppDelegate: NSObject, NSApplicationDelegate {
    var onTerminate: (() -> Void)?
    var onOpenBackupFile: ((URL) -> Void)?
    var onDidFinishLaunching: (() -> Void)?

    private var windowObservers: [NSObjectProtocol] = []

    func applicationDidFinishLaunching(_ notification: Notification) {
        let center = NotificationCenter.default
        let updatePolicy: (Notification) -> Void = { [weak self] _ in
            // Defer one tick so the closing window has finished hiding.
            DispatchQueue.main.async {
                self?.syncActivationPolicy()
            }
        }

        windowObservers = [
            center.addObserver(forName: NSWindow.didBecomeKeyNotification, object: nil, queue: .main, using: updatePolicy),
            center.addObserver(forName: NSWindow.willCloseNotification, object: nil, queue: .main, using: updatePolicy),
            center.addObserver(forName: NSWindow.didMiniaturizeNotification, object: nil, queue: .main, using: updatePolicy),
        ]

        onDidFinishLaunching?()
    }

    func application(_ application: NSApplication, open urls: [URL]) {
        if let backup = urls.first(where: { $0.pathExtension.lowercased() == "hsbackup" }) {
            onOpenBackupFile?(backup)
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        for observer in windowObservers {
            NotificationCenter.default.removeObserver(observer)
        }
        windowObservers.removeAll()
        onTerminate?()
    }

    /// Shows Homestead in the Dock & ⌘Tab while a standard window (Setup, Settings, Logs)
    /// is open, and returns quietly to a menu-bar-only accessory once closed.
    private func syncActivationPolicy() {
        let hasVisibleStandardWindow = NSApp.windows.contains { window in
            guard window.isVisible, !window.isMiniaturized else { return false }
            // Exclude MenuBarExtra's status bar window and transient popovers/panels.
            let className = NSStringFromClass(type(of: window))
            if className.contains("StatusBar") || className.contains("Popover") {
                return false
            }
            return window.canBecomeMain && !(window is NSPanel)
        }

        let target: NSApplication.ActivationPolicy = hasVisibleStandardWindow ? .regular : .accessory
        if NSApp.activationPolicy() != target {
            NSApp.setActivationPolicy(target)
            if target == .regular {
                NSApp.activate(ignoringOtherApps: true)
            }
        }
    }
}

@main
struct HomesteadApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var appState: AppState
    @Environment(\.openWindow) private var openWindow
    private let launchOptions: DevLaunchOptions

    init() {
        let options = DevLaunchOptions.current()
        self.launchOptions = options
        let state = AppState.configuredForLaunch(options)
        _appState = StateObject(wrappedValue: state)

        // Wire lifecycle callbacks eagerly so Launch at Login (where no Setup window
        // opens and MenuBarExtra's popover `.task` hasn't run yet) still boots the hub
        // and handles `.hsbackup` file opens and termination cleanly.
        appDelegate.onTerminate = { [weak state] in
            Task { @MainActor in
                state?.shutdown()
            }
        }
        appDelegate.onOpenBackupFile = { [weak state] url in
            Task { @MainActor in
                state?.pendingRestoreFileURL = url
                state?.setupOpenedExplicitly = true
                state?.setupStep = .welcome
                NSApp.activate(ignoringOtherApps: true)
            }
        }
        appDelegate.onDidFinishLaunching = { [weak state] in
            Task { @MainActor in
                guard let state else { return }
                if !options.mockMode {
                    await state.boot()
                }
            }
        }
    }

    var body: some Scene {
        MenuBarExtra("Homestead", systemImage: appState.menuBarSymbolName) {
            MenuBarView()
                .environmentObject(appState)
                .task {
                    wireWindowHandlers()
                    if !launchOptions.mockMode {
                        await appState.boot()
                    }
                }
        }
        .menuBarExtraStyle(.window)

        Window("Homestead Setup", id: "setup") {
            SetupAssistantView()
                .environmentObject(appState)
                .task {
                    wireWindowHandlers()
                    if !launchOptions.mockMode {
                        await appState.boot()
                    }
                }
        }
        .defaultSize(width: 680, height: 700)
        .defaultPosition(.center)

        Window("Hub Logs", id: "logs") {
            HubLogsView()
                .environmentObject(appState)
        }
        .defaultSize(width: 620, height: 400)

        Settings {
            SettingsView()
                .environmentObject(appState)
        }
        .commands {
            CommandGroup(after: .appSettings) {
                Button("Refresh Status") {
                    Task { await appState.refreshCoreState() }
                }
                .keyboardShortcut("r", modifiers: .command)
            }
        }
    }

    private func wireWindowHandlers() {
        let open = openWindow
        let options = launchOptions
        appDelegate.onOpenBackupFile = { [weak appState] url in
            Task { @MainActor in
                appState?.pendingRestoreFileURL = url
                appState?.setupOpenedExplicitly = true
                appState?.setupStep = .welcome
                open(id: "setup")
                NSApp.activate(ignoringOtherApps: true)
            }
        }
        if options.openSetupOnLaunch {
            open(id: "setup")
            NSApp.activate(ignoringOtherApps: true)
        }
        if options.openLogsOnLaunch {
            open(id: "logs")
            NSApp.activate(ignoringOtherApps: true)
        }
    }
}
