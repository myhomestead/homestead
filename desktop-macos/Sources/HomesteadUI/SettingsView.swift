import AppKit
import SwiftUI

public struct SettingsView: View {
    @EnvironmentObject private var appState: AppState

    public init() {}

    public var body: some View {
        TabView {
            GeneralSettingsTab()
                .tabItem { Label("General", systemImage: "gear") }

            BackupsSettingsTab()
                .tabItem { Label("Backups", systemImage: "externaldrive") }

            NetworkSettingsTab()
                .tabItem { Label("Network", systemImage: "wifi") }

            AboutSettingsTab()
                .tabItem { Label("About", systemImage: "house") }
        }
        .environmentObject(appState)
        .frame(width: 500, height: 390)
    }
}

// MARK: - General

private struct GeneralSettingsTab: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.openWindow) private var openWindow
    @State private var dataSize: String?
    @State private var appsFolderError: String?

    private var activeAppsFolderURL: URL? {
        if let path = appState.appStorageSettings?.folder, !path.isEmpty {
            return URL(fileURLWithPath: path, isDirectory: true)
        }
        let home = FileManager.default.homeDirectoryForCurrentUser
        return home.appendingPathComponent("Homestead Apps", isDirectory: true)
    }

    var body: some View {
        Form {
            Section {
                Toggle("Start Homestead when I log in", isOn: Binding(
                    get: { appState.launchAtLogin },
                    set: { appState.toggleLaunchAtLogin($0) }
                ))
                Toggle("Keep Mac awake while plugged in", isOn: $appState.keepAwake)
                Toggle("Notify when devices connect or backups fail", isOn: $appState.notificationsEnabled)
            }

            Section("Data & Diagnostics") {
                LabeledContent("Apps folder") {
                    HStack(spacing: 6) {
                        Text(activeAppsFolderURL?.path ?? "~/Homestead Apps")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        if let folderURL = activeAppsFolderURL {
                            Button("Reveal") {
                                NSWorkspace.shared.activateFileViewerSelecting([folderURL])
                            }
                            .controlSize(.small)
                        }
                        Button("Choose…") {
                            pickAppsFolder()
                        }
                        .controlSize(.small)
                    }
                }

                if let appsFolderError {
                    Text(appsFolderError)
                        .font(.caption)
                        .foregroundStyle(.red)
                }

                LabeledContent("Data folder") {
                    HStack(spacing: 8) {
                        Text(HubProcess.dataDirectory.path)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Button("Reveal") {
                            NSWorkspace.shared.activateFileViewerSelecting([HubProcess.dataDirectory])
                        }
                        .controlSize(.small)
                    }
                }

                if let dataSize {
                    LabeledContent("Disk usage", value: dataSize)
                }

                HStack {
                    Button("View Hub Logs…") {
                        openWindow(id: "logs")
                        NSApp.activate(ignoringOtherApps: true)
                    }
                    Button("Restart Homestead") {
                        Task { await appState.restartHub() }
                    }
                    Spacer()
                    Button("Open Web Console") {
                        appState.openWebConsole()
                    }
                }
                .controlSize(.small)
            }
        }
        .formStyle(.grouped)
        .task {
            dataSize = HubProcess.dataDirectorySizeString()
            await appState.refreshDashboardData()
        }
    }

    private func pickAppsFolder() {
        OpenPanelHelper.chooseFolder(prompt: "Choose Apps Folder") { url in
            guard let url else { return }
            Task {
                appsFolderError = nil
                do {
                    try await appState.chooseAppsFolder(path: url.path)
                } catch {
                    appsFolderError = error.localizedDescription
                }
            }
        }
    }
}

// MARK: - Backups

private struct BackupsSettingsTab: View {
    @EnvironmentObject private var appState: AppState
    @State private var errorMessage: String?

    private var activeBackupFolderURL: URL? {
        let path = appState.backups?.folder ?? appState.backupSettings?.folder
        guard let path, !path.isEmpty else { return nil }
        return URL(fileURLWithPath: path, isDirectory: true)
    }

    var body: some View {
        Form {
            Section("Encrypted Daily Backups") {
                LabeledContent("Folder") {
                    HStack(spacing: 6) {
                        Text(activeBackupFolderURL?.path ?? "On this Mac")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        if let folderURL = activeBackupFolderURL {
                            Button("Reveal") {
                                NSWorkspace.shared.activateFileViewerSelecting([folderURL])
                            }
                            .controlSize(.small)
                        }
                        Button("Choose…") {
                            pickFolder()
                        }
                        .controlSize(.small)
                    }
                }

                LabeledContent("Recovery key") {
                    if appState.backupSettings?.recoveryKeySet == true {
                        Label("Set", systemImage: "checkmark.circle.fill")
                            .font(.callout)
                            .foregroundStyle(.green)
                    } else {
                        Text("Not set")
                            .foregroundStyle(.secondary)
                    }
                }

                if let latest = appState.backups?.results.first {
                    LabeledContent("Latest backup") {
                        let when = appState.lastBackupRelativeTime ?? "Completed"
                        let size = HomesteadFormatters.byteCount(latest.sizeBytes)
                        Text("\(when) (\(size))")
                            .foregroundStyle(.secondary)
                    }
                } else {
                    LabeledContent("Latest backup", value: "None yet")
                }

                HStack(spacing: 8) {
                    Button {
                        Task {
                            errorMessage = nil
                            do {
                                try await appState.runBackupNow()
                            } catch {
                                errorMessage = error.localizedDescription
                            }
                        }
                    } label: {
                        if appState.isBackingUp {
                            HStack(spacing: 6) {
                                ProgressView().controlSize(.small)
                                Text("Backing Up…")
                            }
                        } else {
                            Text("Back Up Now")
                        }
                    }
                    .disabled(appState.isBackingUp)

                    Button {
                        Task {
                            errorMessage = nil
                            do {
                                try await appState.verifyLatestBackup()
                            } catch {
                                errorMessage = error.localizedDescription
                            }
                        }
                    } label: {
                        if appState.isVerifyingBackup {
                            HStack(spacing: 6) {
                                ProgressView().controlSize(.small)
                                Text("Verifying…")
                            }
                        } else {
                            Text("Verify Latest")
                        }
                    }
                    .disabled(appState.isVerifyingBackup || appState.backups?.results.isEmpty != false)
                }

                if let verify = appState.lastVerifyResult {
                    Label(
                        verify.detail ?? (verify.ok ? "Latest backup verified." : "Verification failed."),
                        systemImage: verify.ok ? "checkmark.seal.fill" : "exclamationmark.triangle.fill"
                    )
                    .font(.caption)
                    .foregroundStyle(verify.ok ? .green : .red)
                } else if let msg = appState.backupStatusMessage {
                    Text(msg).font(.caption).foregroundStyle(.green)
                }

                if let errorMessage {
                    Text(errorMessage).font(.caption).foregroundStyle(.red)
                }
            }
        }
        .formStyle(.grouped)
        .task {
            await appState.refreshDashboardData()
        }
    }

    private func pickFolder() {
        OpenPanelHelper.chooseFolder(prompt: "Choose Backup Folder") { url in
            guard let url else { return }
            Task {
                errorMessage = nil
                do {
                    try await appState.chooseBackupFolder(path: url.path, label: url.lastPathComponent)
                } catch {
                    errorMessage = error.localizedDescription
                }
            }
        }
    }
}

// MARK: - Network

private struct NetworkSettingsTab: View {
    @EnvironmentObject private var appState: AppState
    @State private var errorMessage: String?
    @State private var copiedField: String?
    @State private var showQRPopover = false

    var body: some View {
        Form {
            Section("Home Wi-Fi") {
                if let lanIP = appState.homestead?.lanIPOrigin {
                    copyableAddressRow(label: "Direct IP", value: lanIP)
                }
                if let lanMDNS = appState.homestead?.lanOrigin {
                    copyableAddressRow(label: "Local address", value: lanMDNS)
                }
                if appState.homestead?.lanIPOrigin == nil && appState.homestead?.lanOrigin == nil {
                    Text("Listening on this Mac only (localhost).")
                        .foregroundStyle(.secondary)
                }
            }

            Section("Remote Access") {
                if let ts = appState.tailscale, ts.active == true, let origin = appState.homestead?.tailscaleOrigin ?? ts.origin {
                    copyableAddressRow(label: "Tailscale", value: origin)
                } else if let ts = appState.tailscale, ts.running == true, let origin = ts.origin {
                    Button("Turn On Tailscale (\(origin))") {
                        Task {
                            errorMessage = nil
                            do {
                                try await appState.enableTailscale()
                                Haptics.tap(.levelChange)
                            } catch {
                                errorMessage = error.localizedDescription
                            }
                        }
                    }
                } else {
                    Text("Configure Tailscale, Cloudflare Tunnel, or a front door in the web console.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                if let errorMessage {
                    Text(errorMessage).font(.caption).foregroundStyle(.red)
                }
            }

            Section("Phone Pairing") {
                HStack {
                    Button {
                        Task {
                            _ = await appState.ensureAdminInvite()
                            showQRPopover = true
                        }
                    } label: {
                        Label("Show Phone QR Code…", systemImage: "qrcode")
                    }
                    .popover(isPresented: $showQRPopover, arrowEdge: .trailing) {
                        phoneQRPopoverContent
                    }

                    Spacer()

                    Button("Refresh") {
                        Task { await appState.refreshCoreState() }
                    }
                    .controlSize(.small)
                }
            }
        }
        .formStyle(.grouped)
        .task {
            await appState.refreshDashboardData()
        }
    }

    private func copyableAddressRow(label: String, value: String) -> some View {
        LabeledContent(label) {
            HStack(spacing: 6) {
                Text(value)
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Button {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(value, forType: .string)
                    Haptics.tap(.generic)
                    copiedField = label
                    Task {
                        try? await Task.sleep(for: .seconds(1.8))
                        if copiedField == label { copiedField = nil }
                    }
                } label: {
                    Image(systemName: copiedField == label ? "checkmark" : "doc.on.doc")
                        .font(.caption)
                        .foregroundStyle(copiedField == label ? .green : .secondary)
                        .contentTransition(.symbolEffect(.replace))
                }
                .buttonStyle(.borderless)
                .help("Copy \(label)")
            }
        }
    }

    @ViewBuilder
    private var phoneQRPopoverContent: some View {
        VStack(spacing: 12) {
            if let url = appState.adminInvite?.bestPhoneEndpoint.url {
                QRCodeView(string: url, size: 156)
                Text("Scan with your phone's camera")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else {
                Text("No phone-reachable address available yet.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .frame(width: 200)
            }
        }
        .padding(16)
    }
}

// MARK: - About

private struct AboutSettingsTab: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.openWindow) private var openWindow

    private var appVersion: String {
        let short = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.1.0"
        let build = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "1"
        return "Version \(short) (\(build))"
    }

    var body: some View {
        VStack(spacing: 16) {
            Spacer(minLength: 4)

            HomesteadEmblem(size: 64)

            VStack(spacing: 4) {
                Text("Homestead")
                    .font(.title2.weight(.semibold))
                Text(appVersion)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Text("Your private family server, crafted for macOS.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .padding(.top, 2)
            }

            HStack(spacing: 24) {
                statPill(
                    title: "Apps",
                    value: "\(appState.stats?.apps ?? appState.installedApps.count)"
                )
                statPill(
                    title: "Files",
                    value: "\(appState.stats?.files ?? 0)"
                )
                statPill(
                    title: "Access",
                    value: appState.reachabilityLabel
                )
            }
            .padding(.vertical, 10)
            .padding(.horizontal, 18)
            .background(Color.primary.opacity(0.04))
            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))

            HStack(spacing: 10) {
                Button("Open Web Console") {
                    appState.openWebConsole()
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)

                Button("View Hub Logs…") {
                    openWindow(id: "logs")
                    NSApp.activate(ignoringOtherApps: true)
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }

            Spacer(minLength: 4)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task {
            await appState.refreshDashboardData()
        }
    }

    private func statPill(title: String, value: String) -> some View {
        VStack(spacing: 2) {
            Text(value)
                .font(.callout.weight(.semibold))
            Text(title)
                .font(.caption2)
                .foregroundStyle(.secondary)
        }
    }
}

#if DEBUG
#Preview("Settings") {
    SettingsView()
        .environmentObject(AppState.preview(.running))
}
#endif
