import AppKit
import SwiftUI

public struct MenuBarView: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.openWindow) private var openWindow

    @StateObject private var modifiers = ModifierKeyObserver()
    @State private var copiedAddress = false
    @State private var copiedAPI = false
    @State private var copiedMCP = false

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
                if appState.pendingProposalsCount > 0 {
                    pendingProposalsSection
                    Divider()
                }
                runningSections
            }

            if modifiers.isOptionPressed {
                Divider()
                diagnosticsSection
            }

            Divider()

            VStack(alignment: .leading, spacing: 4) {
                Toggle("Notify on new proposals", isOn: $appState.proposalNotificationsEnabled)
                    .toggleStyle(.checkbox)
                    .font(.callout)
                    .padding(.horizontal, 14)
                    .padding(.top, 8)

                Toggle("Keep Mac awake while plugged in", isOn: $appState.keepAwake)
                    .toggleStyle(.checkbox)
                    .font(.callout)
                    .padding(.horizontal, 14)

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
                    title: "Server Logs…",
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
                    copyText(address)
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
            Text("Create your initial superuser to finish setup.")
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

    private var pendingProposalsSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Label(
                    "\(appState.pendingProposalsCount) Pending \(appState.pendingProposalsCount == 1 ? "Proposal" : "Proposals")",
                    systemImage: "tray.full.fill"
                )
                .font(.caption.weight(.semibold))
                .foregroundStyle(.orange)

                Spacer()

                Button("Open Inbox") {
                    appState.openWebConsole(route: "/inbox")
                }
                .buttonStyle(.link)
                .font(.caption)
            }

            ForEach(appState.pendingProposals.prefix(3)) { proposal in
                VStack(alignment: .leading, spacing: 5) {
                    Text(proposal.title.isEmpty ? proposal.path : proposal.title)
                        .font(.callout.weight(.medium))
                        .lineLimit(2)

                    Text(proposal.notificationSubtitle)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)

                    HStack(spacing: 6) {
                        let busy = appState.decidingProposalIDs.contains(proposal.id)
                        Button("Approve") {
                            Task { await appState.approveProposal(id: proposal.id) }
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.mini)
                        .disabled(busy)

                        Button("Reject") {
                            Task { await appState.rejectProposal(id: proposal.id) }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.mini)
                        .disabled(busy)

                        Spacer()

                        Button("Details") {
                            appState.openWebConsole(route: "/inbox")
                        }
                        .buttonStyle(.borderless)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                    }
                }
                .padding(8)
                .background(Color.primary.opacity(0.04))
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
            }

            if let err = appState.proposalActionError, !err.isEmpty {
                Text(err)
                    .font(.caption2)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private var runningSections: some View {
        VStack(alignment: .leading, spacing: 2) {
            MenuRowButton(
                title: "Open Data UI",
                systemImage: "safari",
                shortcutLabel: "⌘O",
                keyEquivalent: "o"
            ) {
                appState.openWebConsole()
            }

            MenuRowButton(
                title: appState.pendingProposalsCount > 0
                    ? "Review Inbox (\(appState.pendingProposalsCount))"
                    : "Review Inbox",
                systemImage: appState.pendingProposalsCount > 0 ? "tray.full.fill" : "tray"
            ) {
                appState.openWebConsole(route: "/inbox")
            }

            MenuRowButton(
                title: copiedAPI ? "Copied API URL" : "Copy API URL",
                systemImage: copiedAPI ? "checkmark" : "network"
            ) {
                copyText(appState.apiURLString)
                copiedAPI = true
                Task {
                    try? await Task.sleep(for: .seconds(1.8))
                    copiedAPI = false
                }
            }

            MenuRowButton(
                title: copiedMCP ? "Copied MCP URL" : "Copy MCP URL",
                systemImage: copiedMCP ? "checkmark" : "bolt.horizontal"
            ) {
                copyText(appState.mcpURLString)
                copiedMCP = true
                Task {
                    try? await Task.sleep(for: .seconds(1.8))
                    copiedMCP = false
                }
            }

            MenuRowButton(
                title: appState.isBackingUp ? "Backing Up…" : "Back Up Now",
                systemImage: "arrow.clockwise.icloud",
                isDisabled: appState.isBackingUp
            ) {
                Task { await appState.runBackupNow() }
            }

            MenuRowButton(title: "Settings…", systemImage: "gear") {
                appState.openWebConsole(route: "/settings")
            }
        }
        .padding(.vertical, 6)
    }

    private var diagnosticsSection: some View {
        VStack(alignment: .leading, spacing: 2) {
            MenuRowButton(title: "Copy Console URL", systemImage: "link") {
                copyText(appState.hubProcess.consoleURL.absoluteString)
            }
            MenuRowButton(title: "Reveal Data Folder", systemImage: "internaldrive") {
                appState.revealDataFolder()
            }
            MenuRowButton(title: "Restart Server", systemImage: "arrow.triangle.2.circlepath") {
                Task { await appState.restartHub() }
            }
        }
        .padding(.vertical, 6)
    }

    private func copyText(_ value: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(value, forType: .string)
        Haptics.tap(.generic)
    }
}
