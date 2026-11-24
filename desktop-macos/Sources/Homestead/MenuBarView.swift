import AppKit
import SwiftUI

struct MenuBarView: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.openWindow) private var openWindow
    @Environment(\.openSettings) private var openSettings

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // Header
            HStack(spacing: 10) {
                Circle()
                    .fill(statusColor)
                    .frame(width: 8, height: 8)
                VStack(alignment: .leading, spacing: 1) {
                    Text("Homestead")
                        .font(.headline)
                    Text(statusSubtitle)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer()
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 12)

            Divider()

            if appState.needsSetup {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Finish setting up your Homestead.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                    Button("Open Setup…") {
                        appState.setupStep = .welcome
                        openWindow(id: "setup")
                        NSApp.activate(ignoringOtherApps: true)
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                }
                .padding(14)
            } else {
                // Quick-launch installed apps
                let openable = appState.installedApps.filter { $0.hasPages == true && $0.url != nil }
                if !openable.isEmpty {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Apps")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 14)
                            .padding(.top, 8)
                            .padding(.bottom, 2)

                        ForEach(openable) { app in
                            if let urlString = app.url, let url = URL(string: urlString) {
                                MenuRowButton(title: app.displayName, systemImage: "app") {
                                    NSWorkspace.shared.open(url)
                                }
                            }
                        }
                    }
                    .padding(.bottom, 6)

                    Divider()
                }

                VStack(alignment: .leading, spacing: 2) {
                    MenuRowButton(title: "Open Web Console", systemImage: "safari") {
                        appState.openWebConsole()
                    }
                    MenuRowButton(title: "Connect a Phone…", systemImage: "iphone") {
                        appState.setupOpenedExplicitly = true
                        appState.setupStep = .phone
                        Task { await appState.preparePhoneStep() }
                        openWindow(id: "setup")
                        NSApp.activate(ignoringOtherApps: true)
                    }
                    MenuRowButton(title: "Setup Assistant…", systemImage: "wand.and.stars") {
                        appState.setupOpenedExplicitly = true
                        appState.setupStep = .apps
                        Task { await appState.loadStarterApps() }
                        openWindow(id: "setup")
                        NSApp.activate(ignoringOtherApps: true)
                    }
                }
                .padding(.vertical, 6)
            }

            Divider()

            VStack(alignment: .leading, spacing: 6) {
                Toggle("Keep Mac awake while plugged in", isOn: $appState.keepAwake)
                    .toggleStyle(.checkbox)
                    .font(.callout)
                    .padding(.horizontal, 14)
                    .padding(.top, 8)

                MenuRowButton(title: "Settings…", systemImage: "gear", shortcut: "⌘,") {
                    openSettings()
                    NSApp.activate(ignoringOtherApps: true)
                }
            }
            .padding(.bottom, 6)

            Divider()

            MenuRowButton(title: "Quit Homestead", systemImage: "power", shortcut: "⌘Q") {
                appState.shutdown()
                NSApp.terminate(nil)
            }
            .padding(.vertical, 6)
        }
        .frame(width: 270)
    }

    private var statusColor: Color {
        if appState.startupError != nil { return .red }
        if appState.isStarting { return .orange }
        return .green
    }

    private var statusSubtitle: String {
        if appState.startupError != nil { return "Not running" }
        if appState.isStarting { return "Starting…" }
        if appState.needsSetup { return "Needs setup" }
        if let lanIP = appState.homestead?.lanIPOrigin {
            return lanIP.replacingOccurrences(of: "http://", with: "")
        }
        return "Running on this Mac"
    }
}

private struct MenuRowButton: View {
    let title: String
    let systemImage: String
    var shortcut: String? = nil
    let action: () -> Void

    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: systemImage)
                    .frame(width: 16)
                    .foregroundStyle(.secondary)
                Text(title)
                    .font(.callout)
                Spacer()
                if let shortcut {
                    Text(shortcut)
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .contentShape(Rectangle())
            .background(hovered ? Color.primary.opacity(0.08) : Color.clear)
            .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 4)
        .onHover { hovered = $0 }
    }
}
