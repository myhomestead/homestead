import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct SetupAssistantView: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.dismissWindow) private var dismissWindow

    @State private var errorMessage: String?
    @State private var isBusy = false
    @State private var showRestoreSheet = false
    @State private var showInviteSheet = false
    @State private var showRemoteSheet = false

    var body: some View {
        VStack(spacing: 0) {
            if appState.isStarting {
                loadingView
            } else if let startupError = appState.startupError {
                startupErrorView(startupError)
            } else {
                contentView
                Divider()
                footerBar
            }
        }
        .frame(width: 540, height: 520)
        .background(.windowBackground)
        .sheet(isPresented: $showRestoreSheet) {
            RestoreBackupSheet {
                showRestoreSheet = false
                dismissWindow(id: "setup")
            }
            .environmentObject(appState)
        }
        .sheet(isPresented: $showInviteSheet) {
            InvitePersonSheet()
                .environmentObject(appState)
        }
        .sheet(isPresented: $showRemoteSheet) {
            RemoteAccessSheet()
                .environmentObject(appState)
        }
        .onDisappear {
            appState.stopPhonePolling()
            appState.setupOpenedExplicitly = false
        }
        .onChange(of: appState.isStarting) { _, starting in
            if !starting && !appState.needsSetup && appState.startupError == nil && !appState.setupOpenedExplicitly {
                dismissWindow(id: "setup")
            }
        }
    }

    private var loadingView: some View {
        VStack(spacing: 12) {
            ProgressView()
                .controlSize(.regular)
            Text("Starting your Homestead…")
                .font(.callout)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func startupErrorView(_ message: String) -> some View {
        VStack(spacing: 14) {
            Image(systemName: "exclamationmark.triangle")
                .font(.system(size: 32))
                .foregroundStyle(.secondary)
            Text("Could not start Homestead")
                .font(.title3.weight(.semibold))
            Text(message)
                .font(.callout)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 380)
            Button("Try Again") {
                Task { await appState.boot() }
            }
            .buttonStyle(.borderedProminent)
        }
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    @ViewBuilder
    private var contentView: some View {
        Group {
            switch appState.setupStep {
            case .welcome:
                WelcomeStepView(errorMessage: $errorMessage)
            case .apps:
                StarterAppsStepView(errorMessage: $errorMessage)
            case .phone:
                ConnectPhoneStepView(
                    errorMessage: $errorMessage,
                    showInviteSheet: $showInviteSheet,
                    showRemoteSheet: $showRemoteSheet
                )
            case .backups:
                BackupsStepView(errorMessage: $errorMessage)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    private var footerBar: some View {
        HStack {
            // Left action
            if appState.setupStep == .welcome {
                Button("Restore from Backup…") {
                    showRestoreSheet = true
                }
                .buttonStyle(.link)
            } else if appState.setupStep == .apps && !appState.needsSetup {
                Button("Skip") {
                    dismissWindow(id: "setup")
                }
                .buttonStyle(.borderless)
                .foregroundStyle(.secondary)
            } else {
                Button("Back") {
                    goBack()
                }
            }

            Spacer()

            // Subtle macOS step dots (steps 1..3 after welcome)
            if appState.setupStep != .welcome {
                HStack(spacing: 6) {
                    ForEach([SetupStep.apps, .phone, .backups], id: \.rawValue) { step in
                        Circle()
                            .fill(step == appState.setupStep ? Color.accentColor : Color.secondary.opacity(0.3))
                            .frame(width: 6, height: 6)
                    }
                }
            }

            Spacer()

            // Primary action
            Button(primaryButtonTitle) {
                Task { await handlePrimary() }
            }
            .buttonStyle(.borderedProminent)
            .keyboardShortcut(.defaultAction)
            .disabled(isPrimaryDisabled)
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 14)
    }

    private var primaryButtonTitle: String {
        switch appState.setupStep {
        case .welcome: return "Continue"
        case .apps: return "Continue"
        case .phone: return "Continue"
        case .backups: return "Open Homestead"
        }
    }

    private var isPrimaryDisabled: Bool {
        if isBusy { return true }
        if appState.setupStep == .welcome {
            return appState.adminName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        if appState.setupStep == .backups, appState.recoveryKey != nil && !appState.recoveryConfirmed {
            return true
        }
        return false
    }

    private func goBack() {
        errorMessage = nil
        switch appState.setupStep {
        case .welcome, .apps:
            break
        case .phone:
            appState.stopPhonePolling()
            appState.setupStep = .apps
        case .backups:
            appState.setupStep = .phone
            Task { await appState.preparePhoneStep() }
        }
    }

    private func handlePrimary() async {
        errorMessage = nil
        isBusy = true
        defer { isBusy = false }

        switch appState.setupStep {
        case .welcome:
            do {
                try await appState.submitWelcome()
            } catch {
                errorMessage = error.localizedDescription
            }
        case .apps:
            appState.setupStep = .phone
            await appState.preparePhoneStep()
        case .phone:
            appState.setupStep = .backups
            await appState.prepareBackupsStep()
        case .backups:
            appState.stopPhonePolling()
            await appState.refreshDashboardData()
            dismissWindow(id: "setup")
            appState.openWebConsole()
        }
    }
}

// MARK: - Step 0: Welcome

private struct WelcomeStepView: View {
    @EnvironmentObject private var appState: AppState
    @Binding var errorMessage: String?

    var body: some View {
        VStack(spacing: 18) {
            VStack(spacing: 10) {
                ZStack {
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .fill(Color(red: 0.18, green: 0.44, blue: 0.31).gradient)
                        .frame(width: 52, height: 52)
                    Image(systemName: "house.fill")
                        .font(.system(size: 24, weight: .medium))
                        .foregroundStyle(.white)
                }
                .shadow(color: .black.opacity(0.12), radius: 6, y: 2)

                Text("Welcome to Homestead")
                    .font(.title2.weight(.semibold))
            }

            VStack(alignment: .leading, spacing: 12) {
                WelcomeFeatureRow(
                    symbol: "lock.shield",
                    title: "Private to your home",
                    detail: "Everything lives on this Mac — no cloud accounts or subscriptions."
                )
                WelcomeFeatureRow(
                    symbol: "square.grid.2x2",
                    title: "Apps that share data",
                    detail: "Install starter apps, or create your own in App Studio, on one shared family database."
                )
                WelcomeFeatureRow(
                    symbol: "iphone",
                    title: "Instant on every phone",
                    detail: "Scan one code on Wi-Fi to open your apps from any phone, no passwords."
                )
            }
            .frame(maxWidth: 420, alignment: .leading)

            Form {
                TextField("Your name", text: $appState.adminName, prompt: Text("Alex"))
                if !appState.hasSetupCodeFromProcess {
                    TextField("Setup code", text: $appState.manualSetupCode, prompt: Text("One-time setup code"))
                }
            }
            .formStyle(.grouped)
            .scrollDisabled(true)
            .frame(maxWidth: 420)

            if let errorMessage {
                Text(errorMessage)
                    .font(.footnote)
                    .foregroundStyle(.red)
            }

            Spacer(minLength: 0)
        }
        .padding(.horizontal, 28)
        .padding(.top, 22)
        .frame(maxWidth: .infinity)
    }
}

private struct WelcomeFeatureRow: View {
    let symbol: String
    let title: String
    let detail: String

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: symbol)
                .font(.system(size: 18, weight: .medium))
                .foregroundStyle(Color.accentColor)
                .frame(width: 24, alignment: .center)
                .padding(.top, 1)

            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.callout.weight(.semibold))
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

// MARK: - Step 1: Starter Apps

private struct StarterAppsStepView: View {
    @EnvironmentObject private var appState: AppState
    @Binding var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Add Starter Apps")
                    .font(.title2.weight(.semibold))
                Text("Pick one or two so something is ready the moment you connect your phone.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            .padding(.horizontal, 28)
            .padding(.top, 24)

            if appState.catalog.isEmpty {
                ContentUnavailableView(
                    "No Starter Apps",
                    systemImage: "square.grid.2x2",
                    description: Text("You can install apps anytime from the web console.")
                )
            } else {
                List(appState.catalog) { item in
                    let isInstalled = appState.installedApps.contains(where: { $0.id == item.id })
                    let isInstalling = appState.installingAppIDs.contains(item.id)

                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(item.displayName)
                                .font(.body.weight(.medium))
                            if !item.summary.isEmpty {
                                Text(item.summary)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(2)
                            }
                        }

                        Spacer()

                        if item.isNative, let url = item.externalURL {
                            Link("Get App", destination: url)
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                        } else if isInstalled {
                            Label("Installed", systemImage: "checkmark.circle.fill")
                                .font(.caption.weight(.medium))
                                .foregroundStyle(.green)
                        } else {
                            Button {
                                Task {
                                    errorMessage = nil
                                    do {
                                        try await appState.installApp(item)
                                    } catch {
                                        errorMessage = error.localizedDescription
                                    }
                                }
                            } label: {
                                if isInstalling {
                                    ProgressView().controlSize(.small)
                                } else {
                                    Text("Install")
                                }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(isInstalling)
                        }
                    }
                    .padding(.vertical, 4)
                }
                .listStyle(.inset(alternatesRowBackgrounds: false))
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .stroke(Color.primary.opacity(0.08), lineWidth: 1)
                )
                .padding(.horizontal, 28)
            }

            Label(
                "Want something specific for your family? You can build custom apps in App Studio anytime.",
                systemImage: "sparkles"
            )
            .font(.caption)
            .foregroundStyle(.secondary)
            .padding(.horizontal, 28)

            if let errorMessage {
                Text(errorMessage)
                    .font(.footnote)
                    .foregroundStyle(.red)
                    .padding(.horizontal, 28)
            }

            Spacer(minLength: 6)
        }
        .task {
            if appState.catalog.isEmpty {
                await appState.loadStarterApps()
            }
        }
    }
}

// MARK: - Step 2: Connect Your Phone

private struct ConnectPhoneStepView: View {
    @EnvironmentObject private var appState: AppState
    @Binding var errorMessage: String?
    @Binding var showInviteSheet: Bool
    @Binding var showRemoteSheet: Bool
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Connect Your Phone")
                    .font(.title2.weight(.semibold))
                Text(subtitleText)
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }

            if let device = appState.phoneConnectedDevice {
                HStack(spacing: 12) {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.system(size: 28))
                        .foregroundStyle(.green)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Phone Connected")
                            .font(.headline)
                        Text(connectedDetail(for: device))
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                    Spacer()
                }
                .padding(16)
                .background(Color.green.opacity(0.08))
                .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
            } else if let endpoint = appState.adminInvite?.bestPhoneEndpoint,
                      let urlString = endpoint.url,
                      let shareURL = URL(string: urlString) {
                HStack(alignment: .center, spacing: 20) {
                    QRCodeView(string: urlString, size: 152)

                    VStack(alignment: .leading, spacing: 10) {
                        Link(urlString, destination: shareURL)
                            .font(.system(.caption, design: .monospaced))
                            .lineLimit(3)
                            .truncationMode(.middle)
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color.primary.opacity(0.04))
                            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))

                        HStack(spacing: 8) {
                            Button(copied ? "Copied" : "Copy Link") {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString(urlString, forType: .string)
                                copied = true
                                Task {
                                    try? await Task.sleep(for: .seconds(2))
                                    copied = false
                                }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)

                            ShareLink(item: shareURL) {
                                Label("Share", systemImage: "square.and.arrow.up")
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        }
                    }
                }
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    Text("Right now your Homestead is only listening on this Mac, so phones can't reach it yet.")
                        .font(.callout)
                        .foregroundStyle(.secondary)

                    if let ts = appState.tailscale, ts.running == true, ts.active != true, let origin = ts.origin {
                        Button("Turn On Tailscale (\(origin))") {
                            Task {
                                do {
                                    try await appState.enableTailscale()
                                } catch {
                                    errorMessage = error.localizedDescription
                                }
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                    }
                }
                .padding(14)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.primary.opacity(0.04))
                .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
            }

            Divider()

            HStack(spacing: 12) {
                Button {
                    showInviteSheet = true
                } label: {
                    Label("Invite Someone Else…", systemImage: "person.badge.plus")
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                Button {
                    showRemoteSheet = true
                } label: {
                    Label("Reach Away From Home…", systemImage: "globe")
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.footnote)
                    .foregroundStyle(.red)
            }

            Spacer()
        }
        .padding(.horizontal, 28)
        .padding(.top, 24)
    }

    private var subtitleText: String {
        switch appState.adminInvite?.bestPhoneEndpoint.mode {
        case .remote:
            return "Scan with your phone's camera, or AirDrop / Messages the link to yourself."
        case .lanIP, .lanMDNS:
            return "On the same Wi-Fi, scan with your phone's camera or AirDrop the link."
        default:
            return "Connect your phone to access your Homestead's apps."
        }
    }
}

// MARK: - Step 3: Backups & Recovery

private struct BackupsStepView: View {
    @EnvironmentObject private var appState: AppState
    @Binding var errorMessage: String?
    @State private var copiedKey = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Backups & Recovery")
                    .font(.title2.weight(.semibold))
                Text("Save your recovery key somewhere safe. It unlocks your encrypted backups.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            .padding(.horizontal, 28)
            .padding(.top, 22)

            Form {
                Section("Recovery Key") {
                    if let key = appState.recoveryKey {
                        VStack(alignment: .leading, spacing: 10) {
                            Text(key)
                                .font(.system(.body, design: .monospaced).weight(.semibold))
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .center)
                                .padding(.vertical, 8)
                                .background(Color.primary.opacity(0.04))
                                .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))

                            HStack {
                                Button(copiedKey ? "Copied" : "Copy Key") {
                                    NSPasteboard.general.clearContents()
                                    NSPasteboard.general.setString(key, forType: .string)
                                    copiedKey = true
                                    Task {
                                        try? await Task.sleep(for: .seconds(2))
                                        copiedKey = false
                                    }
                                }
                                Button("Print…") {
                                    RecoveryKeyPrinter.printKey(key)
                                }
                                Spacer()
                            }
                            .controlSize(.small)

                            Toggle("I've saved my recovery key", isOn: $appState.recoveryConfirmed)
                        }
                    } else {
                        LabeledContent("Status", value: appState.backupSettings?.recoveryKeySet == true ? "Already set" : "Not created yet")
                    }
                }

                Section("Daily Backup Folder") {
                    if let suggested = appState.backupSettings?.suggestedFolders, !suggested.isEmpty {
                        ForEach(suggested) { sf in
                            let selected = appState.backupSettings?.folder == sf.path
                            HStack {
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(sf.name)
                                    Text(sf.path)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                        .truncationMode(.middle)
                                }
                                Spacer()
                                if selected {
                                    Label("Selected", systemImage: "checkmark.circle.fill")
                                        .font(.caption)
                                        .foregroundStyle(.green)
                                } else {
                                    Button("Use") {
                                        Task {
                                            errorMessage = nil
                                            do {
                                                try await appState.chooseBackupFolder(path: sf.path, label: sf.name)
                                            } catch {
                                                errorMessage = error.localizedDescription
                                            }
                                        }
                                    }
                                    .controlSize(.small)
                                }
                            }
                        }
                    }

                    HStack {
                        Text(appState.backupSettings?.folder.isEmpty == false ? appState.backupSettings!.folder : "On this Mac")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Spacer()
                        Button("Choose Folder…") {
                            pickFolder()
                        }
                        .controlSize(.small)
                    }

                    if let status = appState.backupStatusMessage {
                        Text(status)
                            .font(.caption)
                            .foregroundStyle(.green)
                    }
                }

                Section {
                    Toggle("Start Homestead when I log in", isOn: Binding(
                        get: { appState.launchAtLogin },
                        set: { appState.toggleLaunchAtLogin($0) }
                    ))
                } footer: {
                    Label("Homestead stays running quietly in your menu bar.", systemImage: "house.fill")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .formStyle(.grouped)

            if let errorMessage {
                Text(errorMessage)
                    .font(.footnote)
                    .foregroundStyle(.red)
                    .padding(.horizontal, 28)
            }
        }
    }

    private func pickFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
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

// MARK: - Sheets

private struct RestoreBackupSheet: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.dismiss) private var dismiss
    let onRestored: () -> Void

    @State private var selectedFile: URL?
    @State private var recoveryKey = ""
    @State private var errorMessage: String?
    @State private var isRestoring = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Restore from Backup")
                .font(.title3.weight(.semibold))
            Text("Bring back your data, files, apps, and people from an encrypted backup.")
                .font(.callout)
                .foregroundStyle(.secondary)

            Form {
                LabeledContent("Backup file") {
                    HStack {
                        Text(selectedFile?.lastPathComponent ?? "None selected")
                            .foregroundStyle(selectedFile == nil ? .secondary : .primary)
                            .lineLimit(1)
                        Button("Choose…") {
                            let panel = NSOpenPanel()
                            panel.canChooseFiles = true
                            panel.canChooseDirectories = false
                            panel.allowedContentTypes = [UTType(filenameExtension: "hsbackup") ?? .data]
                            if panel.runModal() == .OK {
                                selectedFile = panel.url
                            }
                        }
                    }
                }
                TextField("Recovery key", text: $recoveryKey, prompt: Text("XXXX-XXXX-XXXX-…"))
                    .font(.system(.body, design: .monospaced))
            }
            .formStyle(.grouped)
            .scrollDisabled(true)

            if let errorMessage {
                Text(errorMessage)
                    .font(.footnote)
                    .foregroundStyle(.red)
            }

            HStack {
                Button("Cancel") { dismiss() }
                Spacer()
                Button("Restore") {
                    Task { await restore() }
                }
                .buttonStyle(.borderedProminent)
                .disabled(selectedFile == nil || recoveryKey.trimmingCharacters(in: .whitespaces).isEmpty || isRestoring)
            }
        }
        .padding(20)
        .frame(width: 440)
    }

    private func restore() async {
        guard let file = selectedFile else { return }
        isRestoring = true
        errorMessage = nil
        defer { isRestoring = false }
        do {
            try await appState.restoreFromBackup(
                fileURL: file,
                recoveryKey: recoveryKey.trimmingCharacters(in: .whitespacesAndNewlines)
            )
            onRestored()
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

private struct InvitePersonSheet: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.dismiss) private var dismiss

    @State private var name = ""
    @State private var role = "member"
    @State private var createdInvite: InviteResponse?
    @State private var errorMessage: String?
    @State private var isCreating = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Invite Someone")
                .font(.title3.weight(.semibold))

            if let invite = createdInvite, let urlString = invite.bestPhoneEndpoint.url ?? Optional(invite.inviteLink) {
                HStack(spacing: 16) {
                    QRCodeView(string: urlString, size: 136)
                    VStack(alignment: .leading, spacing: 10) {
                        Text("Invite ready for \(name)")
                            .font(.headline)
                        Text(urlString)
                            .font(.system(.caption, design: .monospaced))
                            .lineLimit(3)
                            .textSelection(.enabled)
                        HStack {
                            Button("Copy Link") {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString(urlString, forType: .string)
                            }
                            if let url = URL(string: urlString) {
                                ShareLink(item: url)
                            }
                        }
                        .controlSize(.small)
                    }
                }
            } else {
                Form {
                    TextField("Name", text: $name, prompt: Text("June"))
                    Picker("Role", selection: $role) {
                        Text("Family member").tag("member")
                        Text("Admin").tag("admin")
                        Text("Guest").tag("guest")
                    }
                }
                .formStyle(.grouped)
                .scrollDisabled(true)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.footnote)
                    .foregroundStyle(.red)
            }

            HStack {
                Button(createdInvite == nil ? "Cancel" : "Done") { dismiss() }
                Spacer()
                if createdInvite == nil {
                    Button("Create Invite") {
                        Task { await create() }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty || isCreating)
                }
            }
        }
        .padding(20)
        .frame(width: 440)
    }

    private func create() async {
        isCreating = true
        errorMessage = nil
        defer { isCreating = false }
        do {
            let person = try await appState.client.createPerson(
                displayName: name.trimmingCharacters(in: .whitespacesAndNewlines),
                role: role
            )
            createdInvite = try await appState.client.createInvite(person: "people/\(person.id)")
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

private struct RemoteAccessSheet: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.dismiss) private var dismiss

    @State private var relayURI = ""
    @State private var slug = "home"
    @State private var statusMessage: String?
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Reach Away From Home")
                .font(.title3.weight(.semibold))
            Text("Connect via Tailscale or a shared front door link, or configure your own domain in the web console.")
                .font(.callout)
                .foregroundStyle(.secondary)

            Form {
                if let ts = appState.tailscale, ts.active == true, let origin = appState.homestead?.tailscaleOrigin ?? ts.origin {
                    LabeledContent("Tailscale", value: origin)
                } else if let ts = appState.tailscale, ts.running == true, let origin = ts.origin {
                    LabeledContent("Tailscale") {
                        Button("Turn On (\(origin))") {
                            Task {
                                do {
                                    try await appState.enableTailscale()
                                    statusMessage = "Tailscale enabled."
                                } catch {
                                    errorMessage = error.localizedDescription
                                }
                            }
                        }
                    }
                }

                Section("Shared Front Door Link") {
                    TextField("Front door link", text: $relayURI, prompt: Text("homestead-relay://…"))
                    TextField("Name", text: $slug)
                }
            }
            .formStyle(.grouped)
            .scrollDisabled(true)

            if let statusMessage {
                Text(statusMessage).font(.footnote).foregroundStyle(.green)
            }
            if let errorMessage {
                Text(errorMessage).font(.footnote).foregroundStyle(.red)
            }

            HStack {
                Button("Open Front Door Settings") {
                    if let url = URL(string: "\(appState.hubProcess.consoleURL.absoluteString)#/front-door") {
                        NSWorkspace.shared.open(url)
                    }
                }
                .buttonStyle(.link)
                Spacer()
                Button("Close") { dismiss() }
                Button("Connect") {
                    Task {
                        errorMessage = nil
                        do {
                            try await appState.client.connectSharedFrontDoor(
                                uri: relayURI.trimmingCharacters(in: .whitespacesAndNewlines),
                                name: slug.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "home" : slug
                            )
                            await appState.refreshCoreState()
                            statusMessage = "Front door connected."
                        } catch {
                            errorMessage = error.localizedDescription
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(relayURI.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 460)
    }
}
