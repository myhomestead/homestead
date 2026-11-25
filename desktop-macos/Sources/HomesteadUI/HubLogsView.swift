import AppKit
import SwiftUI

public struct HubLogsView: View {
    @EnvironmentObject private var appState: AppState
    @State private var filterText = ""
    @State private var copied = false

    public init() {}

    private var filteredLogs: [String] {
        let query = filterText.trimmingCharacters(in: .whitespacesAndNewlines)
        if query.isEmpty { return appState.hubLogs }
        return appState.hubLogs.filter { $0.localizedCaseInsensitiveContains(query) }
    }

    public var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass")
                        .foregroundStyle(.secondary)
                    TextField("Filter logs…", text: $filterText)
                        .textFieldStyle(.plain)
                    if !filterText.isEmpty {
                        Button {
                            filterText = ""
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(Color.primary.opacity(0.05))
                .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))

                Button {
                    copyDiagnostics()
                } label: {
                    Label(copied ? "Copied" : "Copy Diagnostics", systemImage: copied ? "checkmark" : "doc.on.doc")
                        .contentTransition(.symbolEffect(.replace))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                Button {
                    NSWorkspace.shared.activateFileViewerSelecting([HubProcess.dataDirectory])
                } label: {
                    Label("Data Folder", systemImage: "folder")
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }
            .padding(12)

            Divider()

            if filteredLogs.isEmpty {
                ContentUnavailableView(
                    appState.hubLogs.isEmpty ? "No Logs Yet" : "No Matching Lines",
                    systemImage: "terminal",
                    description: Text(
                        appState.hubLogs.isEmpty
                            ? "Logs from homestead-hub will appear here as it runs."
                            : "Try clearing the search filter."
                    )
                )
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 3) {
                            ForEach(Array(filteredLogs.enumerated()), id: \.offset) { index, line in
                                Text(line)
                                    .font(.system(size: 11.5, design: .monospaced))
                                    .foregroundStyle(lineColor(line))
                                    .textSelection(.enabled)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .id(index)
                            }
                        }
                        .padding(12)
                    }
                    .background(Color(nsColor: .textBackgroundColor))
                    .onChange(of: filteredLogs.count) { _, count in
                        if count > 0 {
                            proxy.scrollTo(count - 1, anchor: .bottom)
                        }
                    }
                }
            }
        }
        .frame(minWidth: 540, minHeight: 340)
    }

    private func lineColor(_ line: String) -> Color {
        let lower = line.lowercased()
        if lower.contains("error") || lower.contains("fatal") || lower.contains("panic") {
            return .red
        }
        if lower.contains("warn") {
            return .orange
        }
        return .primary
    }

    private func copyDiagnostics() {
        let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "dev"
        let os = ProcessInfo.processInfo.operatingSystemVersionString
        let dataSize = HubProcess.dataDirectorySizeString() ?? "unknown"
        let header = """
        Homestead for macOS (\(version))
        macOS: \(os)
        Data folder: \(HubProcess.dataDirectory.path) (\(dataSize))
        Reachability: \(appState.reachabilityLabel)
        Hub running: \(appState.hubProcess.isRunning)

        --- Recent Hub Logs ---
        """
        let text = header + "\n" + appState.hubLogs.suffix(200).joined(separator: "\n")
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        Haptics.tap(.generic)
        copied = true
        Task {
            try? await Task.sleep(for: .seconds(2))
            copied = false
        }
    }
}

#if DEBUG
#Preview("Hub Logs") {
    HubLogsView()
        .environmentObject(AppState.preview(.running))
}
#endif
