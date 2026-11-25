import AppKit
import SwiftUI
import UniformTypeIdentifiers

public struct SetupAssistantView: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.dismissWindow) private var dismissWindow

    @State private var errorMessage: String?
    @State private var isBusy = false
    @State private var movingForward = true
    @State private var showRestoreSheet = false
    @State private var showInviteSheet = false
    @State private var showRemoteSheet = false

    public init() {}

    public var body: some View {
        VStack(spacing: 0) {
            if appState.isStarting {
                loadingView
            } else if let startupError = appState.startupError {
                startupErrorView(startupError)
            } else {
                HStack(spacing: 0) {
                    contentView
                        .frame(maxWidth: .infinity, maxHeight: .infinity)

                    Divider()

                    LiveHomePreviewView(
                        homesteadName: appState.effectiveHomesteadName,
                        emblem: appState.selectedEmblem,
                        accent: appState.activeAccentPreset,
                        installedApps: appState.installedApps,
                        wishes: appState.appWishes,
                        memberNames: previewMemberNames,
                        phoneConnectedDevice: appState.phoneConnectedDevice,
                        backupReady: appState.recoveryConfirmed || appState.lastVerifyResult?.ok == true
                    )
                    .frame(width: 268)
                }
                Divider()
                footerBar
            }
        }
        .frame(width: 800, height: 610)
        .background(.windowBackground)
        .background(WindowConfigurator(movableByBackground: true))
        .tint(appState.activeAccentPreset.color)
        .sheet(isPresented: $showRestoreSheet) {
            RestoreBackupSheet(initialFileURL: appState.pendingRestoreFileURL) {
                showRestoreSheet = false
                appState.pendingRestoreFileURL = nil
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
            if !starting && appState.pendingRestoreFileURL != nil {
                showRestoreSheet = true
                return
            }
            if !starting && !appState.needsSetup && appState.startupError == nil && !appState.setupOpenedExplicitly {
                dismissWindow(id: "setup")
            }
        }
        .onChange(of: appState.pendingRestoreFileURL) { _, url in
            if url != nil && !appState.isStarting {
                showRestoreSheet = true
            }
        }
    }

    private var previewMemberNames: [String] {
        var names: [String] = []
        let admin = appState.adminName.trimmingCharacters(in: .whitespacesAndNewlines)
        if !admin.isEmpty {
            names.append(admin)
        } else if let sessionName = appState.session?.displayName, !sessionName.isEmpty {
            names.append(sessionName)
        }
        for member in appState.invitedMemberNames where !names.contains(member) {
            names.append(member)
        }
        return names
    }

    private var loadingView: some View {
        VStack(spacing: 14) {
            HomesteadEmblem(size: 48)
            ProgressView()
                .controlSize(.small)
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

    private var stepTransition: AnyTransition {
        let insertionEdge: Edge = movingForward ? .trailing : .leading
        let removalEdge: Edge = movingForward ? .leading : .trailing
        return .asymmetric(
            insertion: .move(edge: insertionEdge).combined(with: .opacity),
            removal: .move(edge: removalEdge).combined(with: .opacity)
        )
    }

    @ViewBuilder
    private var contentView: some View {
        ZStack(alignment: .topLeading) {
            switch appState.setupStep {
            case .welcome:
                WelcomeStepView(errorMessage: $errorMessage)
                    .transition(stepTransition)
            case .apps:
                StarterAppsStepView(errorMessage: $errorMessage)
                    .transition(stepTransition)
            case .phone:
                ConnectPhoneStepView(
                    errorMessage: $errorMessage,
                    showInviteSheet: $showInviteSheet,
                    showRemoteSheet: $showRemoteSheet
                )
                .transition(stepTransition)
            case .backups:
                BackupsStepView(errorMessage: $errorMessage)
                    .transition(stepTransition)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .clipped()
        .animation(.spring(response: 0.34, dampingFraction: 0.86), value: appState.setupStep)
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
                Button("Close") {
                    dismissWindow(id: "setup")
                }
                .buttonStyle(.borderless)
                .foregroundStyle(.secondary)
                .keyboardShortcut("w", modifiers: .command)
            } else {
                Button("Back") {
                    goBack()
                }
            }

            Spacer()

            // Animated macOS step indicator (steps 1..3 after welcome)
            if appState.setupStep != .welcome {
                HStack(spacing: 6) {
                    ForEach([SetupStep.apps, .phone, .backups], id: \.rawValue) { step in
                        let isCurrent = step == appState.setupStep
                        let isCompleted = step.rawValue < appState.setupStep.rawValue
                        Capsule()
                            .fill(
                                isCurrent
                                    ? appState.activeAccentPreset.color
                                    : (isCompleted ? Color.green.opacity(0.7) : Color.secondary.opacity(0.28))
                            )
                            .frame(width: isCurrent ? 18 : 6, height: 6)
                            .animation(.spring(response: 0.3, dampingFraction: 0.8), value: appState.setupStep)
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
        movingForward = false
        withAnimation(.spring(response: 0.34, dampingFraction: 0.86)) {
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
    }

    private func handlePrimary() async {
        errorMessage = nil
        isBusy = true
        movingForward = true
        defer { isBusy = false }

        switch appState.setupStep {
        case .welcome:
            do {
                try await appState.submitWelcome()
                Haptics.tap(.levelChange)
            } catch {
                errorMessage = error.localizedDescription
            }
        case .apps:
            withAnimation(.spring(response: 0.34, dampingFraction: 0.86)) {
                appState.setupStep = .phone
            }
            await appState.preparePhoneStep()
        case .phone:
            withAnimation(.spring(response: 0.34, dampingFraction: 0.86)) {
                appState.setupStep = .backups
            }
            await appState.prepareBackupsStep()
        case .backups:
            appState.stopPhonePolling()
            await appState.refreshDashboardData()
            Haptics.tap(.levelChange)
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
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Welcome to Homestead")
                        .font(.title2.weight(.semibold))
                    Text("Your family's private apps and data, kept at home on this Mac.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }

                HomeTopologyDiagramView(
                    emblem: appState.selectedEmblem,
                    homesteadName: appState.effectiveHomesteadName,
                    accent: appState.activeAccentPreset
                )

                // Compact name + personalization card
                VStack(alignment: .leading, spacing: 11) {
                    HStack(spacing: 10) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Your name")
                                .font(.caption.weight(.medium))
                                .foregroundStyle(.secondary)
                            TextField("Alex", text: $appState.adminName)
                                .textFieldStyle(.roundedBorder)
                        }

                        VStack(alignment: .leading, spacing: 4) {
                            Text("Homestead name")
                                .font(.caption.weight(.medium))
                                .foregroundStyle(.secondary)
                            TextField(
                                appState.effectiveHomesteadName,
                                text: Binding(
                                    get: {
                                        appState.homesteadNameEdited ? appState.homesteadName : appState.effectiveHomesteadName
                                    },
                                    set: { newValue in
                                        appState.homesteadNameEdited = true
                                        appState.homesteadName = newValue
                                    }
                                )
                            )
                            .textFieldStyle(.roundedBorder)
                        }
                    }

                    if !appState.hasSetupCodeFromProcess {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Setup code")
                                .font(.caption.weight(.medium))
                                .foregroundStyle(.secondary)
                            TextField("One-time setup code", text: $appState.manualSetupCode)
                                .textFieldStyle(.roundedBorder)
                        }
                    }

                    Divider()

                    HStack(spacing: 10) {
                        Text("Emblem")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.secondary)
                            .frame(width: 56, alignment: .leading)

                        HStack(spacing: 5) {
                            ForEach(HomesteadAppearance.emblems, id: \.self) { emoji in
                                let active = appState.selectedEmblem == emoji
                                Button {
                                    withAnimation(.spring(response: 0.28, dampingFraction: 0.72)) {
                                        appState.selectedEmblem = emoji
                                    }
                                    Haptics.tap(.generic)
                                } label: {
                                    Text(emoji)
                                        .font(.system(size: 15))
                                        .frame(width: 28, height: 28)
                                        .background(active ? appState.activeAccentPreset.color.opacity(0.16) : Color(nsColor: .controlBackgroundColor))
                                        .clipShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
                                        .overlay(
                                            RoundedRectangle(cornerRadius: 7, style: .continuous)
                                                .stroke(active ? appState.activeAccentPreset.color : Color.primary.opacity(0.1), lineWidth: active ? 1.6 : 1)
                                        )
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }

                    HStack(spacing: 10) {
                        Text("Color")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.secondary)
                            .frame(width: 56, alignment: .leading)

                        HStack(spacing: 8) {
                            ForEach(HomesteadAppearance.accents) { preset in
                                let active = appState.selectedAccentHex.lowercased() == preset.hex
                                Button {
                                    withAnimation(.easeInOut(duration: 0.22)) {
                                        appState.selectedAccentHex = preset.hex
                                    }
                                    Haptics.tap(.generic)
                                } label: {
                                    ZStack {
                                        Circle()
                                            .fill(preset.color)
                                            .frame(width: 22, height: 22)
                                        if active {
                                            Image(systemName: "checkmark")
                                                .font(.system(size: 10, weight: .bold))
                                                .foregroundStyle(.white)
                                        }
                                    }
                                    .padding(2)
                                    .overlay(
                                        Circle()
                                            .stroke(active ? Color.primary.opacity(0.6) : Color.clear, lineWidth: 1.5)
                                    )
                                }
                                .buttonStyle(.plain)
                                .help(preset.label)
                            }
                        }
                    }
                }
                .padding(14)
                .background(Color.primary.opacity(0.03))
                .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .stroke(Color.primary.opacity(0.08), lineWidth: 1)
                )

                if let errorMessage {
                    Text(errorMessage)
                        .font(.footnote)
                        .foregroundStyle(.red)
                }
            }
            .padding(.horizontal, 24)
            .padding(.vertical, 20)
        }
    }
}

// MARK: - Step 1: Starter Apps

private struct StarterAppsStepView: View {
    @EnvironmentObject private var appState: AppState
    @Binding var errorMessage: String?

    @State private var wishInput = ""
    @State private var savingWish = false

    private let wishExamples = ["Track our dog's meds", "Babysitter info", "Kids' chores"]

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Add Starter Apps")
                        .font(.title2.weight(.semibold))
                    Text("Pick one or two so something is ready the moment you connect your phone.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }

                AppMeshDiagramView(
                    installedIDs: Set(appState.installedApps.map(\.id)),
                    accent: appState.activeAccentPreset
                )

                if appState.catalog.isEmpty {
                    ContentUnavailableView(
                        "No Starter Apps",
                        systemImage: "square.grid.2x2",
                        description: Text("You can install apps anytime from the web console.")
                    )
                    .frame(height: 160)
                } else {
                    VStack(spacing: 8) {
                        ForEach(appState.catalog) { item in
                            let isInstalled = appState.installedApps.contains(where: { $0.id == item.id })
                            let isInstalling = appState.installingAppIDs.contains(item.id)

                            HStack(spacing: 11) {
                                AppIconBadge(appID: item.id, displayName: item.displayName, size: 34)

                                VStack(alignment: .leading, spacing: 2) {
                                    Text(item.displayName)
                                        .font(.callout.weight(.semibold))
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
                                        .font(.caption.weight(.semibold))
                                        .foregroundStyle(.green)
                                        .symbolEffect(.bounce, value: isInstalled)
                                        .transition(.scale.combined(with: .opacity))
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
                            .padding(.horizontal, 12)
                            .padding(.vertical, 9)
                            .background(isInstalled ? Color.green.opacity(0.07) : Color(nsColor: .controlBackgroundColor))
                            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                            .overlay(
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .stroke(isInstalled ? Color.green.opacity(0.28) : Color.primary.opacity(0.08), lineWidth: 1)
                            )
                            .animation(.spring(response: 0.3, dampingFraction: 0.8), value: isInstalled)
                        }
                    }
                }

                // Inline "Wish for an app" box
                VStack(alignment: .leading, spacing: 8) {
                    Label("Wish for a custom app", systemImage: "sparkles")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(appState.activeAccentPreset.color)

                    HStack(spacing: 8) {
                        TextField("Describe an app you'd love (built with AI in App Studio)", text: $wishInput)
                            .textFieldStyle(.roundedBorder)
                            .font(.caption)

                        Button(savingWish ? "Saving…" : "Save") {
                            Task {
                                savingWish = true
                                errorMessage = nil
                                defer { savingWish = false }
                                do {
                                    try await appState.saveAppWish(wishInput)
                                    wishInput = ""
                                } catch {
                                    errorMessage = error.localizedDescription
                                }
                            }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .disabled(wishInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || savingWish)
                    }

                    HStack(spacing: 6) {
                        Text("Ideas:")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                        ForEach(wishExamples, id: \.self) { idea in
                            Button(idea) {
                                wishInput = idea
                            }
                            .buttonStyle(.plain)
                            .font(.caption2.weight(.medium))
                            .padding(.horizontal, 7)
                            .padding(.vertical, 3)
                            .background(Color.primary.opacity(0.05))
                            .clipShape(Capsule())
                        }
                    }
                }
                .padding(11)
                .background(Color.primary.opacity(0.025))
                .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .stroke(appState.activeAccentPreset.color.opacity(0.28), style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
                )

                if let errorMessage {
                    Text(errorMessage)
                        .font(.footnote)
                        .foregroundStyle(.red)
                }
            }
            .padding(.horizontal, 24)
            .padding(.vertical, 20)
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
            HStack(alignment: .top) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Connect Your Phone")
                        .font(.title2.weight(.semibold))
                    Text(subtitleText)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                if appState.phoneConnectedDevice == nil && appState.adminInvite?.bestPhoneEndpoint.url != nil {
                    HStack(spacing: 5) {
                        Circle()
                            .fill(appState.activeAccentPreset.color)
                            .frame(width: 6, height: 6)
                        Text("Listening on Wi-Fi")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(appState.activeAccentPreset.color)
                    }
                    .padding(.horizontal, 9)
                    .padding(.vertical, 5)
                    .background(appState.activeAccentPreset.color.opacity(0.12))
                    .clipShape(Capsule())
                }
            }

            if let device = appState.phoneConnectedDevice {
                HStack(spacing: 14) {
                    ZStack {
                        Circle()
                            .fill(Color.green.opacity(0.18))
                            .frame(width: 48, height: 48)
                        Image(systemName: "checkmark.circle.fill")
                            .font(.system(size: 30))
                            .foregroundStyle(.green)
                            .symbolEffect(.bounce, value: device)
                    }

                    VStack(alignment: .leading, spacing: 3) {
                        Text("Phone Connected!")
                            .font(.headline)
                        Text(connectedDetail(for: device))
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer()
                }
                .padding(18)
                .background(Color.green.opacity(0.10))
                .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .stroke(Color.green.opacity(0.30), lineWidth: 1.2)
                )
                .transition(.scale(scale: 0.94).combined(with: .opacity))
            } else if let endpoint = appState.adminInvite?.bestPhoneEndpoint,
                      let urlString = endpoint.url,
                      let shareURL = URL(string: urlString) {
                HStack(alignment: .center, spacing: 18) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 14, style: .continuous)
                            .fill(Color.white)
                            .shadow(color: .black.opacity(0.06), radius: 6, y: 2)
                        QRCodeView(string: urlString, size: 148)
                            .padding(8)
                    }
                    .frame(width: 164, height: 164)
                    .overlay(
                        RoundedRectangle(cornerRadius: 14, style: .continuous)
                            .stroke(appState.activeAccentPreset.color.opacity(0.4), lineWidth: 1.5)
                    )

                    VStack(alignment: .leading, spacing: 10) {
                        Text("Scan with your phone's camera. This screen updates automatically the instant you connect.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)

                        Link(urlString, destination: shareURL)
                            .font(.system(.caption2, design: .monospaced))
                            .lineLimit(3)
                            .truncationMode(.middle)
                            .padding(9)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color.primary.opacity(0.04))
                            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))

                        HStack(spacing: 8) {
                            Button {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString(urlString, forType: .string)
                                Haptics.tap(.generic)
                                copied = true
                                Task {
                                    try? await Task.sleep(for: .seconds(2))
                                    copied = false
                                }
                            } label: {
                                Label(copied ? "Copied" : "Copy Link", systemImage: copied ? "checkmark" : "doc.on.doc")
                                    .contentTransition(.symbolEffect(.replace))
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
                .padding(14)
                .background(Color.primary.opacity(0.025))
                .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .stroke(Color.primary.opacity(0.08), lineWidth: 1)
                )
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
        .padding(.horizontal, 24)
        .padding(.top, 20)
    }

    private func connectedDetail(for device: String) -> String {
        "\(device) signed in and can now open your Homestead apps."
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

// MARK: - Step 3: Your Safety Net (Backups & Recovery)

private struct BackupsStepView: View {
    @EnvironmentObject private var appState: AppState
    @Binding var errorMessage: String?
    @State private var copiedKey = false

    private var activeFolderLabel: String {
        let folder = appState.backupSettings?.folder ?? ""
        if let match = appState.backupSettings?.suggestedFolders?.first(where: { $0.path == folder }) {
            return match.name
        }
        if !folder.isEmpty {
            return URL(fileURLWithPath: folder).lastPathComponent
        }
        return "Backup folder"
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Your Safety Net")
                        .font(.title2.weight(.semibold))
                    Text("All Homestead data and backups are encrypted—only your recovery key unlocks them.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }

                SafetyNetDiagramView(
                    folderLabel: activeFolderLabel,
                    keySaved: appState.recoveryConfirmed || (appState.backupSettings?.recoveryKeySet == true && appState.recoveryKey == nil),
                    backupDone: appState.lastVerifyResult?.ok == true || appState.backupStatusMessage?.contains("verified") == true,
                    accent: appState.activeAccentPreset
                )

                // 1. Recovery Key passcard
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text("1. SAVE YOUR RECOVERY KEY")
                            .font(.system(size: 10, weight: .bold))
                            .tracking(0.5)
                            .foregroundStyle(.secondary)
                        Spacer()
                        if appState.recoveryConfirmed {
                            Label("Key saved", systemImage: "checkmark.seal.fill")
                                .font(.caption2.weight(.semibold))
                                .foregroundStyle(.green)
                                .transition(.scale.combined(with: .opacity))
                        }
                    }

                    if let key = appState.recoveryKey {
                        VStack(alignment: .leading, spacing: 7) {
                            Text(key)
                                .font(.system(.callout, design: .monospaced).weight(.bold))
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .center)
                                .padding(.vertical, 7)
                                .padding(.horizontal, 10)
                                .background(Color(nsColor: .windowBackgroundColor))
                                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                                .overlay(
                                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                                        .stroke(Color.primary.opacity(0.1), lineWidth: 1)
                                )

                            Text("Shown once. Save it in a password manager or print it with important papers so you never get locked out.")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)

                            HStack(spacing: 8) {
                                Button {
                                    NSPasteboard.general.clearContents()
                                    NSPasteboard.general.setString(key, forType: .string)
                                    Haptics.tap(.generic)
                                    copiedKey = true
                                    Task {
                                        try? await Task.sleep(for: .seconds(2))
                                        copiedKey = false
                                    }
                                } label: {
                                    Label(copiedKey ? "Copied" : "Copy Key", systemImage: copiedKey ? "checkmark" : "doc.on.doc")
                                        .contentTransition(.symbolEffect(.replace))
                                }

                                Button {
                                    RecoveryKeyPrinter.savePDF(key)
                                } label: {
                                    Label("Save PDF…", systemImage: "doc.richtext")
                                }

                                Button {
                                    RecoveryKeyPrinter.printKey(key)
                                } label: {
                                    Label("Print…", systemImage: "printer")
                                }
                                Spacer()
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)

                            Toggle("I've saved my recovery key somewhere safe", isOn: $appState.recoveryConfirmed)
                                .font(.caption.weight(.medium))
                        }
                        .padding(10)
                        .background(appState.activeAccentPreset.color.opacity(0.07))
                        .clipShape(RoundedRectangle(cornerRadius: 11, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 11, style: .continuous)
                                .stroke(appState.activeAccentPreset.color.opacity(0.28), lineWidth: 1.2)
                        )
                    } else {
                        HStack {
                            Image(systemName: "checkmark.shield.fill")
                                .foregroundStyle(.green)
                            Text(appState.backupSettings?.recoveryKeySet == true ? "Recovery key is already configured." : "Not created yet")
                                .font(.callout)
                            Spacer()
                        }
                        .padding(11)
                        .background(Color.primary.opacity(0.03))
                        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                    }
                }

                // 2. Daily Backup Folder
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("2. DAILY ENCRYPTED BACKUPS")
                            .font(.system(size: 10, weight: .bold))
                            .tracking(0.5)
                            .foregroundStyle(.secondary)
                        Spacer()
                        Button("Choose Folder…") {
                            pickFolder()
                        }
                        .buttonStyle(.link)
                        .font(.caption)
                    }

                    if let suggested = appState.backupSettings?.suggestedFolders, !suggested.isEmpty {
                        HStack(spacing: 8) {
                            ForEach(suggested.prefix(2)) { sf in
                                let selected = appState.backupSettings?.folder == sf.path
                                Button {
                                    Task {
                                        errorMessage = nil
                                        do {
                                            try await appState.chooseBackupFolder(path: sf.path, label: sf.name)
                                        } catch {
                                            errorMessage = error.localizedDescription
                                        }
                                    }
                                } label: {
                                    HStack(spacing: 8) {
                                        Image(systemName: sf.name.lowercased().contains("icloud") ? "icloud.fill" : "folder.fill")
                                            .font(.system(size: 14))
                                            .foregroundStyle(selected ? .green : appState.activeAccentPreset.color)
                                        VStack(alignment: .leading, spacing: 1) {
                                            Text(sf.name)
                                                .font(.caption.weight(.semibold))
                                                .foregroundStyle(.primary)
                                            Text(selected ? "Active" : "Use folder")
                                                .font(.caption2)
                                                .foregroundStyle(selected ? .green : .secondary)
                                        }
                                        Spacer()
                                        if selected {
                                            Image(systemName: "checkmark.circle.fill")
                                                .foregroundStyle(.green)
                                        }
                                    }
                                    .padding(10)
                                    .background(selected ? Color.green.opacity(0.09) : Color(nsColor: .controlBackgroundColor))
                                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                                            .stroke(selected ? Color.green.opacity(0.35) : Color.primary.opacity(0.09), lineWidth: 1)
                                    )
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }

                    if let status = appState.backupStatusMessage {
                        Label(status, systemImage: "checkmark.circle.fill")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.green)
                    }
                }

                // Launch at login
                HStack {
                    Toggle("Start Homestead when I log in", isOn: Binding(
                        get: { appState.launchAtLogin },
                        set: { appState.toggleLaunchAtLogin($0) }
                    ))
                    .font(.caption)
                    Spacer()
                    Label("Runs quietly in menu bar", systemImage: "house.fill")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
                .padding(.top, 2)

                if let errorMessage {
                    Text(errorMessage)
                        .font(.footnote)
                        .foregroundStyle(.red)
                }
            }
            .padding(.horizontal, 24)
            .padding(.vertical, 18)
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

// MARK: - Sheets

private struct RestoreBackupSheet: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.dismiss) private var dismiss
    let initialFileURL: URL?
    let onRestored: () -> Void

    @State private var selectedFile: URL?
    @State private var recoveryKey = ""
    @State private var errorMessage: String?
    @State private var isRestoring = false
    @State private var isDropTargeted = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Restore from Backup")
                .font(.title3.weight(.semibold))
            Text("Drop a .hsbackup file here or choose one from Finder to restore your data, files, apps, and people.")
                .font(.callout)
                .foregroundStyle(.secondary)

            // Drag-and-drop target
            HStack(spacing: 12) {
                Image(systemName: selectedFile == nil ? "arrow.down.doc" : "checkmark.circle.fill")
                    .font(.system(size: 22))
                    .foregroundStyle(selectedFile == nil ? Color.secondary : Color.green)

                VStack(alignment: .leading, spacing: 2) {
                    Text(selectedFile?.lastPathComponent ?? "Drop .hsbackup file here")
                        .font(.callout.weight(.medium))
                        .lineLimit(1)
                    Text(selectedFile?.deletingLastPathComponent().path ?? "or choose a backup file from Finder")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }

                Spacer()

                Button("Choose…") {
                    OpenPanelHelper.chooseBackupFile { url in
                        if let url {
                            selectedFile = url
                            Haptics.tap(.generic)
                        }
                    }
                }
                .controlSize(.small)
            }
            .padding(12)
            .background(isDropTargeted ? Color.accentColor.opacity(0.10) : Color.primary.opacity(0.03))
            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .strokeBorder(
                        isDropTargeted ? Color.accentColor : Color.primary.opacity(0.14),
                        style: StrokeStyle(lineWidth: isDropTargeted ? 1.5 : 1, dash: selectedFile == nil ? [5, 4] : [])
                    )
            )
            .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { providers in
                handleDrop(providers: providers)
            }

            Form {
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
        .frame(width: 460)
        .onAppear {
            if selectedFile == nil, let initialFileURL {
                selectedFile = initialFileURL
            }
        }
    }

    private func handleDrop(providers: [NSItemProvider]) -> Bool {
        guard let provider = providers.first(where: { $0.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) }) else {
            return false
        }
        provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
            let url: URL?
            if let data = item as? Data {
                url = URL(dataRepresentation: data, relativeTo: nil)
            } else if let direct = item as? URL {
                url = direct
            } else {
                url = nil
            }
            guard let url else { return }
            Task { @MainActor in
                selectedFile = url
                Haptics.tap(.levelChange)
            }
        }
        return true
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
            Haptics.tap(.levelChange)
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
    @State private var copied = false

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
                            Button {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString(urlString, forType: .string)
                                Haptics.tap(.generic)
                                copied = true
                                Task {
                                    try? await Task.sleep(for: .seconds(2))
                                    copied = false
                                }
                            } label: {
                                Label(copied ? "Copied" : "Copy Link", systemImage: copied ? "checkmark" : "doc.on.doc")
                                    .contentTransition(.symbolEffect(.replace))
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
            let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
            let person = try await appState.client.createPerson(
                displayName: trimmed,
                role: role
            )
            createdInvite = try await appState.client.createInvite(person: "people/\(person.id)")
            if !appState.invitedMemberNames.contains(trimmed) {
                appState.invitedMemberNames.append(trimmed)
            }
            Haptics.tap(.levelChange)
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
                                    Haptics.tap(.levelChange)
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
                            Haptics.tap(.levelChange)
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

#if DEBUG
#Preview("Welcome") {
    SetupAssistantView()
        .environmentObject(AppState.preview(.needsSetup(step: .welcome)))
}

#Preview("Starter Apps") {
    SetupAssistantView()
        .environmentObject(AppState.preview(.needsSetup(step: .apps)))
}

#Preview("Connect Phone (Wi-Fi QR)") {
    SetupAssistantView()
        .environmentObject(AppState.preview(.needsSetup(step: .phone)))
}

#Preview("Connect Phone (Connected)") {
    SetupAssistantView()
        .environmentObject(AppState.preview(.phoneConnected))
}

#Preview("Backups & Recovery") {
    SetupAssistantView()
        .environmentObject(AppState.preview(.needsSetup(step: .backups)))
}
#endif
