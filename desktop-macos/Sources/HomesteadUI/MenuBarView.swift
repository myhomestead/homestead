import AppKit
import SwiftUI

public struct MenuBarView: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.openWindow) private var openWindow
    @Environment(\.openSettings) private var openSettings

    @StateObject private var modifiers = ModifierKeyObserver()
    @State private var copiedAddress = false
    @State private var statusPulse = false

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
                powerUserSection
            }

            Divider()

            VStack(alignment: .leading, spacing: 4) {
                Toggle("Keep Mac awake while plugged in", isOn: $appState.keepAwake)
                    .toggleStyle(.checkbox)
                    .font(.callout)
                    .padding(.horizontal, 14)
                    .padding(.top, 8)
                    .padding(.bottom, 2)

                MenuRowButton(
                    title: "Settings…",
                    systemImage: "gear",
                    shortcutLabel: "⌘,",
                    keyEquivalent: ","
                ) {
                    openSettings()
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
        .frame(width: 284)
        .task {
            if !appState.isStarting && !appState.needsSetup {
                await appState.refreshDashboardData()
            }
        }
    }

    // MARK: - Header

    private var headerSection: some View {
        HStack(spacing: 10) {
            ZStack {
                if appState.isStarting || appState.isBackingUp {
                    Circle()
                        .fill(statusColor.opacity(0.32))
                        .frame(width: 14, height: 14)
                        .scaleEffect(statusPulse ? 1.25 : 0.8)
                        .animation(.easeInOut(duration: 1.0).repeatForever(autoreverses: true), value: statusPulse)
                        .onAppear { statusPulse = true }
                        .onDisappear { statusPulse = false }
                }
                Circle()
                    .fill(statusColor)
                    .frame(width: 8, height: 8)
            }
            .frame(width: 14, height: 14)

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
                        .contentTransition(.symbolEffect(.replace))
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

    // MARK: - States

    private func errorSection(_ message: String) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(message)
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 8) {
                Button("Restart Homestead") {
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
            Button("Open Setup…") {
                appState.setupStep = .welcome
                openWindow(id: "setup")
                NSApp.activate(ignoringOtherApps: true)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .padding(14)
    }

    @ViewBuilder
    private var runningSections: some View {
        if appState.totalPendingAttentionCount > 0 {
            VStack(alignment: .leading, spacing: 2) {
                let proposals = appState.pendingProposalsCount
                let approvals = appState.pendingApprovalsCount
                let title: String = {
                    if proposals > 0 && approvals > 0 {
                        return "\(appState.totalPendingAttentionCount) items awaiting review"
                    } else if proposals > 0 {
                        return proposals == 1 ? "1 proposal awaiting review" : "\(proposals) proposals awaiting review"
                    } else {
                        return approvals == 1 ? "1 app awaiting approval" : "\(approvals) apps awaiting approval"
                    }
                }()
                let route = proposals > 0 ? "/proposals" : "/apps"
                MenuRowButton(
                    title: title,
                    systemImage: "tray.full.fill",
                    badgeText: "\(appState.totalPendingAttentionCount)"
                ) {
                    appState.openWebConsole(route: route)
                }
            }
            .padding(.vertical, 6)

            Divider()
        }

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
                        let shortcutDigit = index < 9 ? "\(index + 1)" : nil
                        MenuAppRowButton(
                            app: app,
                            shortcutLabel: shortcutDigit.map { "⌘\($0)" },
                            keyEquivalent: shortcutDigit.flatMap { $0.first.map { KeyEquivalent($0) } }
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
            if modifiers.isOptionPressed {
                MenuRowButton(title: "Copy Console URL", systemImage: "link") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(appState.hubProcess.consoleURL.absoluteString, forType: .string)
                    Haptics.tap(.generic)
                }
            } else {
                MenuRowButton(title: "Open Web Console", systemImage: "safari") {
                    appState.openWebConsole()
                }
            }

            MenuRowButton(title: "Connect a Phone…", systemImage: "iphone") {
                appState.setupOpenedExplicitly = true
                appState.setupStep = .phone
                Task { await appState.preparePhoneStep() }
                openWindow(id: "setup")
                NSApp.activate(ignoringOtherApps: true)
            }

            if appState.backupSettings?.recoveryKeySet == true {
                MenuRowButton(
                    title: appState.isBackingUp ? "Backing Up…" : "Back Up Now",
                    systemImage: appState.isBackingUp ? "arrow.triangle.2.circlepath" : "externaldrive.badge.checkmark",
                    isDisabled: appState.isBackingUp
                ) {
                    Task { try? await appState.runBackupNow() }
                }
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

    private var powerUserSection: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text("Diagnostics")
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 14)
                .padding(.top, 6)
                .padding(.bottom, 2)

            MenuRowButton(title: "View Hub Logs…", systemImage: "terminal") {
                openWindow(id: "logs")
                NSApp.activate(ignoringOtherApps: true)
            }
            MenuRowButton(title: "Restart Homestead", systemImage: "arrow.clockwise") {
                Task { await appState.restartHub() }
            }
            MenuRowButton(title: "Reveal Data Folder", systemImage: "folder") {
                NSWorkspace.shared.activateFileViewerSelecting([HubProcess.dataDirectory])
            }
        }
        .padding(.bottom, 6)
    }

    private var statusColor: Color {
        if appState.startupError != nil { return .red }
        if appState.isStarting || appState.isBackingUp { return .orange }
        return .green
    }
}

// MARK: - Row Components

private struct MenuAppRowButton: View {
    let app: InstalledApp
    var shortcutLabel: String? = nil
    var keyEquivalent: KeyEquivalent? = nil
    let action: () -> Void

    @State private var hovered = false

    var body: some View {
        let button = Button(action: action) {
            HStack(spacing: 9) {
                AppIconBadge(appID: app.id, displayName: app.displayName, size: 19)
                Text(app.displayName)
                    .font(.callout)
                    .lineLimit(1)
                Spacer()
                if let shortcutLabel {
                    Text(shortcutLabel)
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .contentShape(Rectangle())
            .background(hovered ? Color.accentColor.opacity(0.14) : Color.clear)
            .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 4)
        .onHover { hovered = $0 }

        if let keyEquivalent {
            button.keyboardShortcut(keyEquivalent, modifiers: .command)
        } else {
            button
        }
    }
}

private struct MenuRowButton: View {
    let title: String
    let systemImage: String
    var shortcutLabel: String? = nil
    var badgeText: String? = nil
    var keyEquivalent: KeyEquivalent? = nil
    var isDisabled: Bool = false
    let action: () -> Void

    @State private var hovered = false

    var body: some View {
        let button = Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: systemImage)
                    .frame(width: 16)
                    .foregroundStyle(badgeText != nil ? Color.accentColor : Color.secondary)
                Text(title)
                    .font(.callout)
                    .fontWeight(badgeText != nil ? .medium : .regular)
                Spacer()
                if let badgeText {
                    Text(badgeText)
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1.5)
                        .background(Color.accentColor)
                        .clipShape(Capsule())
                } else if let shortcutLabel {
                    Text(shortcutLabel)
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .contentShape(Rectangle())
            .background(hovered && !isDisabled ? Color.accentColor.opacity(0.14) : Color.clear)
            .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        }
        .buttonStyle(.plain)
        .disabled(isDisabled)
        .padding(.horizontal, 4)
        .onHover { hovered = $0 }

        if let keyEquivalent {
            button.keyboardShortcut(keyEquivalent, modifiers: .command)
        } else {
            button
        }
    }
}

#if DEBUG
#Preview("Running") {
    MenuBarView()
        .environmentObject(AppState.preview(.running))
}

#Preview("Needs Setup") {
    MenuBarView()
        .environmentObject(AppState.preview(.needsSetup(step: .welcome)))
}

#Preview("Backing Up") {
    MenuBarView()
        .environmentObject(AppState.preview(.backingUp))
}

#Preview("Error") {
    MenuBarView()
        .environmentObject(AppState.preview(.error("Could not reach homestead-hub on port 8787.")))
}
#endif
