import AppKit
import SwiftUI

public struct MenuBarView: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.openWindow) private var openWindow

    @StateObject private var modifiers = ModifierKeyObserver()
    @State private var copiedAddress = false

    public init() {}

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            headerSection

            Divider()

            if let error = appState.startupError {
                errorSection(error)
            } else if appState.needsSetup {
                needsSetupSection
            } else {
                runningSections
            }

            if modifiers.isOptionPressed {
                Divider()
                diagnosticsSection
            }

            Divider()

            VStack(alignment: .leading, spacing: 4) {
                Toggle("Keep Mac awake while plugged in", isOn: $appState.keepAwake)
                    .toggleStyle(.checkbox)
                    .font(.callout)
                    .padding(.horizontal, 14)
                    .padding(.top, 8)

                Toggle("Start at login", isOn: Binding(
                    get: { appState.launchAtLogin },
                    set: { appState.toggleLaunchAtLogin($0) }
                ))
                .toggleStyle(.checkbox)
                .font(.callout)
                .padding(.horizontal, 14)
                .padding(.bottom, 4)

                MenuRowButton(
                    title: "Quick Start…",
                    systemImage: "sparkles"
                ) {
                    openWindow(id: "quickstart")
                    NSApp.activate(ignoringOtherApps: true)
                }

                MenuRowButton(
                    title: "Hub Logs…",
                    systemImage: "terminal"
                ) {
                    openWindow(id: "logs")
                    NSApp.activate(ignoringOtherApps: true)
                }
            }
            .padding(.bottom, 6)

            Divider()

            MenuRowButton(
                title: "Quit Homestead",
                systemImage: "power",
                shortcutLabel: "⌘Q",
                keyEquivalent: "q"
            ) {
                appState.shutdown()
                NSApp.terminate(nil)
            }
            .padding(.vertical, 6)
        }
        .frame(width: 280)
        .task {
            if !appState.isStarting && !appState.needsSetup {
                await appState.refreshDashboardData()
            }
        }
    }

    // MARK: - Header

    private var headerSection: some View {
        HStack(spacing: 10) {
            Circle()
                .fill(statusColor)
                .frame(width: 8, height: 8)

            VStack(alignment: .leading, spacing: 1) {
                Text(appState.homestead?.displayName ?? "Homestead")
                    .font(.headline)
                    .lineLimit(1)
                Text(appState.healthSummaryLine)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }

            Spacer(minLength: 4)

            if !appState.isStarting, !appState.needsSetup, appState.startupError == nil,
               let address = appState.bestReachableURLString {
                Button {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(address, forType: .string)
                    Haptics.tap(.generic)
                    copiedAddress = true
                    Task {
                        try? await Task.sleep(for: .seconds(1.8))
                        copiedAddress = false
                    }
                } label: {
                    Image(systemName: copiedAddress ? "checkmark" : "doc.on.doc")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(copiedAddress ? Color.green : Color.secondary)
                        .frame(width: 24, height: 24)
                        .background(Color.primary.opacity(0.05))
                        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                }
                .buttonStyle(.plain)
                .help("Copy \(address)")
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
    }

    private var statusColor: Color {
        if appState.startupError != nil { return .red }
        if appState.isStarting || appState.isBackingUp || appState.needsSetup { return .orange }
        return .green
    }

    // MARK: - Sections

    private func errorSection(_ message: String) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(message)
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 8) {
                Button("Restart") {
                    Task { await appState.restartHub() }
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)

                Button("Logs…") {
                    openWindow(id: "logs")
                    NSApp.activate(ignoringOtherApps: true)
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }
        }
        .padding(14)
    }

    private var needsSetupSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Finish setting up your Homestead.")
                .font(.callout)
                .foregroundStyle(.secondary)
            Button("Open Quick Start…") {
                openWindow(id: "quickstart")
                NSApp.activate(ignoringOtherApps: true)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .padding(14)
    }

    @ViewBuilder
    private var runningSections: some View {
        let openable = appState.installedApps.filter { $0.hasPages == true && $0.url != nil }
        if !openable.isEmpty {
            VStack(alignment: .leading, spacing: 2) {
                Text("Apps")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 14)
                    .padding(.top, 8)
                    .padding(.bottom, 2)

                ForEach(Array(openable.enumerated()), id: \.element.id) { index, app in
                    if let urlString = app.url, let url = URL(string: urlString) {
                        let digit = index < 9 ? "\(index + 1)" : nil
                        MenuRowButton(
                            title: app.displayName,
                            systemImage: "app.fill",
                            shortcutLabel: digit.map { "⌘\($0)" },
                            keyEquivalent: digit.flatMap { $0.first.map { KeyEquivalent($0) } }
                        ) {
                            NSWorkspace.shared.open(url)
                        }
                    }
                }
            }
            .padding(.bottom, 6)

            Divider()
        }

        VStack(alignment: .leading, spacing: 2) {
            MenuRowButton(title: "Open Homestead", systemImage: "safari") {
                appState.openWebConsole()
            }

            MenuRowButton(title: "Open Homestead Folder", systemImage: "folder") {
                appState.revealHomesteadFolder()
            }

            MenuRowButton(
                title: appState.isBackingUp ? "Backing Up…" : "Back Up Now",
                systemImage: "arrow.clockwise.icloud",
                isDisabled: appState.isBackingUp
            ) {
                Task { await appState.runBackupNow() }
            }

            MenuRowButton(title: "Web Settings…", systemImage: "gear") {
                appState.openWebConsole(route: "/settings")
            }
        }
        .padding(.vertical, 6)
    }

    private var diagnosticsSection: some View {
        VStack(alignment: .leading, spacing: 2) {
            MenuRowButton(title: "Copy Console URL", systemImage: "link") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(appState.hubProcess.consoleURL.absoluteString, forType: .string)
                Haptics.tap(.generic)
            }
            MenuRowButton(title: "Reveal Data Folder", systemImage: "internaldrive") {
                NSWorkspace.shared.activateFileViewerSelecting([appState.hubProcess.dataDir])
            }
            MenuRowButton(title: "Restart Hub", systemImage: "arrow.triangle.2.circlepath") {
                Task { await appState.restartHub() }
            }
        }
        .padding(.vertical, 6)
    }
}
