import AppKit
import SwiftUI

/// Compact, pure-SwiftUI Quick Start & first-run Setup window.
/// Zero `WKWebView` or JavaScript bridge — talks directly to `homestead-hub`
/// and hands off cleanly to the Web Console, CLI, and menu bar tray.
public struct QuickStartView: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.dismissWindow) private var dismissWindow

    @State private var displayName: String = NSFullUserName().isEmpty ? "" : NSFullUserName()
    @State private var customHomesteadName: String = ""
    @State private var selectedApps: Set<String> = Set(
        StarterAppOption.defaults.filter(\.defaultSelected).map(\.id)
    )
    @State private var includeSampleData = true

    @State private var showRestoreMode = false
    @State private var restoreURL: URL?
    @State private var restoreRecoveryKey = ""

    @State private var isBusy = false
    @State private var errorMessage: String?

    @State private var copiedAddress = false
    @State private var copiedMCP = false
    @State private var copiedRecoveryKey = false
    @State private var generatingKey = false

    public init() {}

    private var suggestedHomesteadName: String {
        let first = displayName
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .split(whereSeparator: \.isWhitespace)
            .first
            .map(String.init) ?? ""
        if first.isEmpty { return "Our Homestead" }
        return first.lowercased().hasSuffix("s") ? "\(first)' Homestead" : "\(first)'s Homestead"
    }

    private var effectiveHomesteadName: String {
        let trimmed = customHomesteadName.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? suggestedHomesteadName : trimmed
    }

    public var body: some View {
        Group {
            if appState.isStarting {
                startingView
            } else if let error = appState.startupError {
                startupErrorView(error)
            } else if appState.needsSetup {
                if showRestoreMode || appState.pendingRestoreURL != nil {
                    restoreView
                } else {
                    firstRunSetupView
                }
            } else {
                quickStartHandoffView
            }
        }
        .frame(width: 480)
        .onAppear {
            if let pending = appState.pendingRestoreURL {
                restoreURL = pending
                showRestoreMode = true
            }
        }
        .onChange(of: appState.pendingRestoreURL) { _, next in
            if let next {
                restoreURL = next
                showRestoreMode = true
            }
        }
    }

    // MARK: - Loading & Error

    private var startingView: some View {
        VStack(spacing: 14) {
            HomesteadEmblem(size: 48)
            ProgressView().controlSize(.small)
            Text("Starting your Homestead…")
                .font(.callout)
                .foregroundStyle(.secondary)
        }
        .frame(height: 360)
        .frame(maxWidth: .infinity)
    }

    private func startupErrorView(_ message: String) -> some View {
        VStack(spacing: 14) {
            Image(systemName: "exclamationmark.triangle")
                .font(.system(size: 32))
                .foregroundStyle(.orange)
            Text("Could not start Homestead")
                .font(.title3.weight(.semibold))
            Text(message)
                .font(.callout)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 360)
            Button("Try Again") {
                Task { await appState.boot() }
            }
            .buttonStyle(.borderedProminent)
        }
        .padding(28)
        .frame(height: 360)
    }

    // MARK: - First-Run Setup

    private var firstRunSetupView: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 12) {
                HomesteadEmblem(size: 44)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Welcome to Homestead")
                        .font(.title3.weight(.semibold))
                    Text("Your private personal backend for household apps.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
            }

            Divider()

            VStack(alignment: .leading, spacing: 10) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Your name")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                    TextField("Alex", text: $displayName)
                        .textFieldStyle(.roundedBorder)
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text("Homestead name")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                    TextField(suggestedHomesteadName, text: $customHomesteadName)
                        .textFieldStyle(.roundedBorder)
                }
            }

            VStack(alignment: .leading, spacing: 8) {
                Text("Starter apps")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)

                VStack(spacing: 6) {
                    ForEach(StarterAppOption.defaults) { option in
                        Toggle(isOn: Binding(
                            get: { selectedApps.contains(option.id) },
                            set: { on in
                                if on {
                                    selectedApps.insert(option.id)
                                } else {
                                    selectedApps.remove(option.id)
                                }
                            }
                        )) {
                            HStack(spacing: 8) {
                                Image(systemName: option.symbol)
                                    .foregroundStyle(.secondary)
                                    .frame(width: 16)
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(option.name)
                                        .font(.callout.weight(.medium))
                                    Text(option.summary)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                        .toggleStyle(.checkbox)
                    }
                }
                .padding(10)
                .background(Color.primary.opacity(0.035))
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))

                if !selectedApps.isEmpty {
                    Toggle("Include sample items so I can explore right away", isOn: $includeSampleData)
                        .toggleStyle(.checkbox)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }

            HStack {
                Button("Restore from Backup…") {
                    errorMessage = nil
                    showRestoreMode = true
                }
                .buttonStyle(.link)
                .font(.callout)

                Spacer()

                Button {
                    submitSetup()
                } label: {
                    if isBusy {
                        ProgressView().controlSize(.small)
                    } else {
                        Text("Start My Homestead")
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(isBusy || displayName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(22)
    }

    // MARK: - Restore from Backup

    private var restoreView: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 12) {
                HomesteadEmblem(size: 40)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Restore from Backup")
                        .font(.title3.weight(.semibold))
                    Text("Bring back your database, files, apps, and people.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
            }

            Divider()

            VStack(alignment: .leading, spacing: 6) {
                Text("Backup folder or .hsbackup file")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                HStack {
                    Text(restoreURL?.path ?? "No backup selected")
                        .font(.caption.monospaced())
                        .foregroundStyle(restoreURL == nil ? .secondary : .primary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Button("Choose…") {
                        OpenPanelHelper.chooseBackupItem { url in
                            if let url { restoreURL = url }
                        }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
                .padding(8)
                .background(Color.primary.opacity(0.04))
                .clipShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
            }

            VStack(alignment: .leading, spacing: 4) {
                Text("Emergency recovery key")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                TextField("XXXX-XXXX-XXXX-…", text: $restoreRecoveryKey)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(.body, design: .monospaced))
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }

            HStack {
                Button("Back") {
                    errorMessage = nil
                    showRestoreMode = false
                    appState.pendingRestoreURL = nil
                }
                .buttonStyle(.bordered)

                Spacer()

                Button {
                    submitRestore()
                } label: {
                    if isBusy {
                        ProgressView().controlSize(.small)
                    } else {
                        Text("Restore Backup")
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(
                    isBusy
                        || restoreURL == nil
                        || restoreRecoveryKey.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }
        }
        .padding(22)
    }

    // MARK: - Quick Start Handoff (After Setup / Menu Bar)

    private var quickStartHandoffView: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 12) {
                HomesteadEmblem(size: 42)
                VStack(alignment: .leading, spacing: 2) {
                    Text(appState.homestead?.displayName ?? "Your Homestead")
                        .font(.title3.weight(.semibold))
                    HStack(spacing: 6) {
                        Circle()
                            .fill(Color.green)
                            .frame(width: 7, height: 7)
                        Text(appState.bestReachableURLString ?? "http://localhost:8787")
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                Spacer()
                if let addr = appState.bestReachableURLString {
                    Button(copiedAddress ? "Copied" : "Copy") {
                        copy(addr)
                        copiedAddress = true
                        resetFlagAfterDelay { copiedAddress = false }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }

            Divider()

            // Step 1: Open in Browser
            quickStartCard(
                step: "1",
                title: "Open your Homestead",
                detail: "Browse starter apps, invite family via QR code, or turn on Remote Access."
            ) {
                Button("Open in Browser") {
                    appState.openWebConsole(route: "/admin")
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            }

            // Step 2: AI & CLI
            quickStartCard(
                step: "2",
                title: "Connect AI (MCP) or remix apps",
                detail: "Plug Claude Code or Cursor into /mcp, or open ~/homestead with your coding agent."
            ) {
                HStack(spacing: 8) {
                    Button(copiedMCP ? "Copied Command" : "Copy Claude MCP") {
                        copy("claude mcp add --transport http homestead \(appState.mcpURLString)")
                        copiedMCP = true
                        resetFlagAfterDelay { copiedMCP = false }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Button("Open Homestead Folder") {
                        appState.revealHomesteadFolder()
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }

            // Step 3: Always-on & Safety Net
            quickStartCard(
                step: "3",
                title: "Keep it running & backed up",
                detail: "Homestead lives in your menu bar and encrypts daily backups with your recovery key."
            ) {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 16) {
                        Toggle("Start at login", isOn: Binding(
                            get: { appState.launchAtLogin },
                            set: { appState.toggleLaunchAtLogin($0) }
                        ))
                        .toggleStyle(.checkbox)
                        .font(.caption)

                        Toggle("Keep Mac awake", isOn: $appState.keepAwake)
                            .toggleStyle(.checkbox)
                            .font(.caption)
                    }

                    HStack(spacing: 8) {
                        if let key = appState.recoveryKey, !key.isEmpty {
                            Button(copiedRecoveryKey ? "Copied Key" : "Copy Recovery Key") {
                                copy(key)
                                copiedRecoveryKey = true
                                resetFlagAfterDelay { copiedRecoveryKey = false }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        } else if appState.backupSettings?.recoveryKeySet != true {
                            Button(generatingKey ? "Creating…" : "Create Recovery Key") {
                                createAndCopyRecoveryKey()
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(generatingKey)
                        }

                        Button("Backup Settings…") {
                            appState.openWebConsole(route: "/settings?tab=backups")
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundStyle(.red)
            }

            HStack {
                Text("Closing keeps Homestead running in your menu bar.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Spacer()
                Button("Done") {
                    dismissWindow(id: "quickstart")
                }
                .buttonStyle(.borderedProminent)
            }
        }
        .padding(22)
    }

    private func quickStartCard<Actions: View>(
        step: String,
        title: String,
        detail: String,
        @ViewBuilder actions: () -> Actions
    ) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Text(step)
                .font(.caption.weight(.semibold))
                .foregroundStyle(.white)
                .frame(width: 20, height: 20)
                .background(Color.accentColor)
                .clipShape(Circle())

            VStack(alignment: .leading, spacing: 6) {
                Text(title)
                    .font(.callout.weight(.semibold))
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                actions()
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.primary.opacity(0.035))
        .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
    }

    // MARK: - Actions

    private func submitSetup() {
        isBusy = true
        errorMessage = nil
        let chosen = StarterAppOption.defaults.map(\.id).filter { selectedApps.contains($0) }
        Task {
            do {
                try await appState.completeQuickSetup(
                    displayName: displayName,
                    homesteadName: effectiveHomesteadName,
                    starterAppIDs: chosen,
                    includeSampleData: includeSampleData
                )
            } catch {
                errorMessage = error.localizedDescription
            }
            isBusy = false
        }
    }

    private func submitRestore() {
        guard let restoreURL else { return }
        isBusy = true
        errorMessage = nil
        Task {
            do {
                try await appState.restoreFromBackup(
                    url: restoreURL,
                    recoveryKey: restoreRecoveryKey.trimmingCharacters(in: .whitespacesAndNewlines)
                )
                showRestoreMode = false
            } catch {
                errorMessage = error.localizedDescription
            }
            isBusy = false
        }
    }

    private func createAndCopyRecoveryKey() {
        generatingKey = true
        errorMessage = nil
        Task {
            do {
                let key = try await appState.createRecoveryKeyIfNeeded()
                copy(key)
                copiedRecoveryKey = true
                resetFlagAfterDelay { copiedRecoveryKey = false }
            } catch {
                errorMessage = error.localizedDescription
            }
            generatingKey = false
        }
    }

    private func copy(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        Haptics.tap(.generic)
    }

    private func resetFlagAfterDelay(_ reset: @escaping @MainActor () -> Void) {
        Task {
            try? await Task.sleep(for: .seconds(2))
            reset()
        }
    }
}
