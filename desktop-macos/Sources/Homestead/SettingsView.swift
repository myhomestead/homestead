import AppKit
import SwiftUI

struct SettingsView: View {
    @EnvironmentObject private var appState: AppState

    var body: some View {
        TabView {
            GeneralSettingsTab()
                .tabItem { Label("General", systemImage: "gear") }

            BackupsSettingsTab()
                .tabItem { Label("Backups", systemImage: "externaldrive") }

            NetworkSettingsTab()
                .tabItem { Label("Network", systemImage: "wifi") }
        }
        .environmentObject(appState)
        .frame(width: 480, height: 320)
    }
}

private struct GeneralSettingsTab: View {
    @EnvironmentObject private var appState: AppState

    var body: some View {
        Form {
            Section {
                Toggle("Start Homestead when I log in", isOn: Binding(
                    get: { appState.launchAtLogin },
                    set: { appState.toggleLaunchAtLogin($0) }
                ))
                Toggle("Keep Mac awake while plugged in", isOn: $appState.keepAwake)
            }

            Section("Data Location") {
                LabeledContent("Folder") {
                    HStack {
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
            }

            Section {
                Button("Open Web Console") {
                    appState.openWebConsole()
                }
            }
        }
        .formStyle(.grouped)
    }
}

private struct BackupsSettingsTab: View {
    @EnvironmentObject private var appState: AppState
    @State private var errorMessage: String?

    var body: some View {
        Form {
            Section("Encrypted Daily Backups") {
                LabeledContent("Folder") {
                    HStack {
                        Text(appState.backupSettings?.folder.isEmpty == false ? appState.backupSettings!.folder : "On this Mac")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Button("Choose…") {
                            pickFolder()
                        }
                        .controlSize(.small)
                    }
                }

                LabeledContent("Recovery key", value: appState.backupSettings?.recoveryKeySet == true ? "Set" : "Not set")

                Button("Back Up Now") {
                    Task {
                        errorMessage = nil
                        do {
                            try await appState.runBackupNow()
                        } catch {
                            errorMessage = error.localizedDescription
                        }
                    }
                }

                if let msg = appState.backupStatusMessage {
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
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.prompt = "Choose Backup Folder"

        if panel.runModal() == .OK, let url = panel.url {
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

private struct NetworkSettingsTab: View {
    @EnvironmentObject private var appState: AppState
    @State private var errorMessage: String?

    var body: some View {
        Form {
            Section("Home Wi-Fi") {
                if let lanIP = appState.homestead?.lanIPOrigin {
                    LabeledContent("Direct IP") {
                        Text(lanIP)
                            .font(.system(.caption, design: .monospaced))
                            .textSelection(.enabled)
                    }
                }
                if let lanMDNS = appState.homestead?.lanOrigin {
                    LabeledContent("Local address") {
                        Text(lanMDNS)
                            .font(.system(.caption, design: .monospaced))
                            .textSelection(.enabled)
                    }
                }
                if appState.homestead?.lanIPOrigin == nil && appState.homestead?.lanOrigin == nil {
                    Text("Listening on this Mac only (localhost).")
                        .foregroundStyle(.secondary)
                }
            }

            Section("Remote Access") {
                if let ts = appState.tailscale, ts.active == true, let origin = appState.homestead?.tailscaleOrigin ?? ts.origin {
                    LabeledContent("Tailscale", value: origin)
                } else if let ts = appState.tailscale, ts.running == true, let origin = ts.origin {
                    Button("Turn On Tailscale (\(origin))") {
                        Task {
                            errorMessage = nil
                            do {
                                try await appState.enableTailscale()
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
        }
        .formStyle(.grouped)
        .task {
            await appState.refreshDashboardData()
        }
    }
}
