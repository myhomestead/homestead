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

    /// Shows Homestead in the Dock & ⌘Tab while Quick Start or Hub Logs is open,
    /// returning quietly to a menu-bar-only tray accessory when closed.
    private func syncActivationPolicy() {
        let hasVisibleStandardWindow = NSApp.windows.contains { window in
            guard window.isVisible, !window.isMiniaturized else { return false }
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
    @StateObject private var appState = AppState()
    @Environment(\.openWindow) private var openWindow
    private let launchOptions = DevLaunchOptions.current()

    var body: some Scene {
        MenuBarExtra {
            MenuBarView()
                .environmentObject(appState)
                .task {
                    await bootIfNeeded()
                }
        } label: {
            if appState.pendingProposalsCount > 0 {
                HStack(spacing: 3) {
                    Image(systemName: appState.menuBarSymbolName)
                    Text("\(appState.pendingProposalsCount)")
                }
            } else {
                Image(systemName: appState.menuBarSymbolName)
            }
        }
        .menuBarExtraStyle(.window)

        Window("Homestead Quick Start", id: "quickstart") {
            QuickStartView()
                .environmentObject(appState)
                .task {
                    await bootIfNeeded()
                }
        }
        .windowResizability(.contentSize)
        .defaultPosition(.center)

        Window("Server Logs", id: "logs") {
            HubLogsView()
                .environmentObject(appState)
        }
        .defaultSize(width: 620, height: 400)
    }

    @MainActor
    private func bootIfNeeded() async {
        wireDelegate()
        guard appState.isStarting else { return }
        await appState.boot()
        if appState.needsSetup || launchOptions.openQuickStartOnLaunch {
            openWindow(id: "quickstart")
            NSApp.activate(ignoringOtherApps: true)
        }
    }

    private func wireDelegate() {
        let open = openWindow
        let options = launchOptions
        appDelegate.onTerminate = { [weak appState] in
            Task { @MainActor in
                appState?.shutdown()
            }
        }
        appDelegate.onOpenBackupFile = { [weak appState] url in
            Task { @MainActor in
                appState?.pendingRestoreURL = url
                open(id: "quickstart")
                NSApp.activate(ignoringOtherApps: true)
            }
        }
        appDelegate.onDidFinishLaunching = { [weak appState] in
            Task { @MainActor in
                if options.openQuickStartOnLaunch {
                    open(id: "quickstart")
                    NSApp.activate(ignoringOtherApps: true)
                }
                if options.openLogsOnLaunch {
                    open(id: "logs")
                    NSApp.activate(ignoringOtherApps: true)
                }
                if let appState, appState.isStarting {
                    await appState.boot()
                    if appState.needsSetup {
                        open(id: "quickstart")
                        NSApp.activate(ignoringOtherApps: true)
                    }
                }
            }
        }
    }
}
