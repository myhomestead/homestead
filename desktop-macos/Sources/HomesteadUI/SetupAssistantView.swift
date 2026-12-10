import AppKit
import SwiftUI
import WebKit

/// Native macOS window hosting the single, unified Web Setup Assistant inside a
/// `WKWebView` with a thin JavaScript bridge (`window.webkit.messageHandlers.homesteadDesktop`)
/// for macOS-native capabilities (Finder folder picker, Launch at Login, AirDrop/Share,
/// native PDF save/print, and `.hsbackup` double-click restore).
public struct SetupAssistantView: View {
    @EnvironmentObject private var appState: AppState
    @Environment(\.dismissWindow) private var dismissWindow

    public init() {}

    public var body: some View {
        ZStack {
            if appState.isStarting {
                loadingView
            } else if let startupError = appState.startupError {
                startupErrorView(startupError)
            } else if appState.isPreviewMode {
                previewPlaceholderView
            } else {
                SetupWebView(
                    url: targetURL,
                    appState: appState,
                    onClose: { openConsole in
                        appState.setupOpenedExplicitly = false
                        dismissWindow(id: "setup")
                        if openConsole {
                            appState.openWebConsole()
                        }
                    }
                )
            }
        }
        .frame(minWidth: 680, idealWidth: 960, minHeight: 620, idealHeight: 720)
        .background(.windowBackground)
        .onDisappear {
            appState.stopPhonePolling()
            appState.setupOpenedExplicitly = false
        }
        .onChange(of: appState.isStarting) { _, starting in
            if !starting && !appState.needsSetup && appState.startupError == nil
                && !appState.setupOpenedExplicitly && appState.pendingRestoreFileURL == nil {
                dismissWindow(id: "setup")
            }
        }
    }

    private var targetURL: URL {
        let isRestore = appState.pendingRestoreFileURL != nil
        let effectiveStep: SetupStep = appState.needsSetup ? .welcome : appState.setupStep
        return appState.hubProcess.setupURL(step: effectiveStep, restore: isRestore)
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

    /// Lightweight offline placeholder used only in Xcode Previews and headless
    /// snapshot tests where no live `homestead-hub` HTTP server is running.
    private var previewPlaceholderView: some View {
        VStack(spacing: 16) {
            HomesteadEmblem(size: 56)
            Text("Homestead Setup")
                .font(.title2.weight(.semibold))
            Text("Unified Web Setup Assistant (step: \(appState.setupStep.webQueryName))")
                .font(.callout)
                .foregroundStyle(.secondary)
            if let device = appState.phoneConnectedDevice {
                Label("\(device) connected", systemImage: "checkmark.circle.fill")
                    .foregroundStyle(.green)
            }
        }
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

// MARK: - WKWebView Bridge

private struct SetupWebView: NSViewRepresentable {
    let url: URL
    let appState: AppState
    let onClose: (Bool) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(appState: appState, onClose: onClose)
    }

    func makeNSView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        let controller = WKUserContentController()
        controller.add(context.coordinator, name: "homesteadDesktop")

        let initPayload: [String: Any] = [
            "platform": "macos",
            "launchAtLogin": appState.launchAtLogin,
            "defaultAdminName": appState.adminName,
            "pendingRestoreName": appState.pendingRestoreFileURL?.lastPathComponent as Any,
            "initialStep": appState.setupStep.webQueryName,
        ].compactMapValues { value -> Any? in
            if case Optional<Any>.none = value { return nil }
            return value
        }

        if let jsonData = try? JSONSerialization.data(withJSONObject: initPayload),
           let jsonString = String(data: jsonData, encoding: .utf8) {
            let script = WKUserScript(
                source: "window.__homesteadDesktopInfo = \(jsonString);",
                injectionTime: .atDocumentStart,
                forMainFrameOnly: true
            )
            controller.addUserScript(script)
        }

        config.userContentController = controller
        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.setValue(false, forKey: "drawsBackground")
        context.coordinator.webView = webView
        context.coordinator.lastLoadedURL = url
        webView.load(URLRequest(url: url))
        return webView
    }

    func updateNSView(_ webView: WKWebView, context: Context) {
        context.coordinator.appState = appState
        context.coordinator.onClose = onClose
        if context.coordinator.lastLoadedURL != url {
            context.coordinator.lastLoadedURL = url
            webView.load(URLRequest(url: url))
        }
    }

    static func dismantleNSView(_ webView: WKWebView, coordinator: Coordinator) {
        webView.configuration.userContentController.removeScriptMessageHandler(forName: "homesteadDesktop")
    }

    @MainActor
    final class Coordinator: NSObject, WKScriptMessageHandler, WKNavigationDelegate {
        var appState: AppState
        var onClose: (Bool) -> Void
        weak var webView: WKWebView?
        var lastLoadedURL: URL?

        init(appState: AppState, onClose: @escaping (Bool) -> Void) {
            self.appState = appState
            self.onClose = onClose
        }

        func webView(
            _ webView: WKWebView,
            decidePolicyFor navigationAction: WKNavigationAction,
            decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
        ) {
            guard let target = navigationAction.request.url else {
                decisionHandler(.allow)
                return
            }
            let host = target.host?.lowercased() ?? ""
            let isLocalHub = (host == "localhost" || host == "127.0.0.1")
                && (target.port == Int(appState.hubProcess.listenPort))
            if isLocalHub || target.scheme == "about" {
                decisionHandler(.allow)
            } else {
                NSWorkspace.shared.open(target)
                decisionHandler(.cancel)
            }
        }

        func userContentController(
            _ userContentController: WKUserContentController,
            didReceive message: WKScriptMessage
        ) {
            guard let dict = message.body as? [String: Any],
                  let reqID = dict["id"] as? String,
                  let action = dict["action"] as? String else {
                return
            }
            let payload = dict["payload"] as? [String: Any] ?? [:]

            Task { @MainActor [weak self] in
                guard let self else { return }
                await self.handleBridgeAction(id: reqID, action: action, payload: payload)
            }
        }

        private func handleBridgeAction(id: String, action: String, payload: [String: Any]) async {
            switch action {
            case "chooseBackupFolder":
                OpenPanelHelper.chooseFolder(prompt: "Choose Backup Folder") { [weak self] url in
                    Task { @MainActor in
                        self?.resolveJS(id: id, value: ["path": url?.path as Any])
                    }
                }

            case "setLaunchAtLogin":
                let enabled = payload["enabled"] as? Bool ?? false
                appState.toggleLaunchAtLogin(enabled)
                resolveJS(id: id, value: ["enabled": appState.launchAtLogin])

            case "shareUrl":
                if let urlStr = payload["url"] as? String,
                   let shareURL = URL(string: urlStr),
                   let view = webView {
                    let picker = NSSharingServicePicker(items: [shareURL])
                    let anchor = NSRect(x: view.bounds.midX, y: view.bounds.midY, width: 1, height: 1)
                    picker.show(relativeTo: anchor, of: view, preferredEdge: .minY)
                }
                resolveJS(id: id, value: ["ok": true])

            case "saveRecoveryPdf":
                if let key = payload["key"] as? String, !key.isEmpty {
                    RecoveryKeyPrinter.savePDF(key)
                }
                resolveJS(id: id, value: ["ok": true])

            case "printRecoveryKey":
                if let key = payload["key"] as? String, !key.isEmpty {
                    RecoveryKeyPrinter.printKey(key)
                }
                resolveJS(id: id, value: ["ok": true])

            case "restorePendingBackup":
                guard let fileURL = appState.pendingRestoreFileURL else {
                    resolveJS(id: id, error: "No pending backup file selected.")
                    return
                }
                let key = (payload["recoveryKey"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                let setupCode = (payload["setupCode"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                do {
                    try await appState.restoreFromBackup(
                        fileURL: fileURL,
                        recoveryKey: key,
                        setupCodeOverride: setupCode.isEmpty ? nil : setupCode
                    )
                    resolveJS(id: id, value: ["ok": true])
                } catch {
                    resolveJS(id: id, error: error.localizedDescription)
                }

            case "notifyStateChanged":
                await appState.refreshCoreState()
                resolveJS(id: id, value: ["ok": true])

            case "finishSetup":
                let openConsole = payload["openConsole"] as? Bool ?? true
                await appState.refreshCoreState()
                Haptics.tap(.levelChange)
                resolveJS(id: id, value: ["ok": true])
                onClose(openConsole)

            case "closeSetupWindow":
                resolveJS(id: id, value: ["ok": true])
                onClose(false)

            case "openExternal":
                if let urlStr = payload["url"] as? String, let url = URL(string: urlStr) {
                    NSWorkspace.shared.open(url)
                }
                resolveJS(id: id, value: ["ok": true])

            default:
                resolveJS(id: id, error: "Unknown bridge action: \(action)")
            }
        }

        private func resolveJS(id: String, value: [String: Any]? = nil, error: String? = nil) {
            guard let webView else { return }
            let idJSON = jsonLiteral(id)
            let valJSON: String
            if let value,
               let data = try? JSONSerialization.data(withJSONObject: value.compactMapValues { v -> Any? in
                   if case Optional<Any>.none = v { return NSNull() }
                   return v
               }),
               let str = String(data: data, encoding: .utf8) {
                valJSON = str
            } else {
                valJSON = "null"
            }
            let errJSON = error.map { jsonLiteral($0) } ?? "null"
            let js = "window.__homesteadDesktopResolve && window.__homesteadDesktopResolve(\(idJSON), \(valJSON), \(errJSON));"
            webView.evaluateJavaScript(js, completionHandler: nil)
        }

        private func jsonLiteral(_ string: String) -> String {
            guard let data = try? JSONSerialization.data(withJSONObject: [string]),
                  let arr = String(data: data, encoding: .utf8),
                  arr.count >= 2 else {
                return "\"\""
            }
            return String(arr.dropFirst().dropLast())
        }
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

#Preview("Connect Phone") {
    SetupAssistantView()
        .environmentObject(AppState.preview(.needsSetup(step: .phone)))
}

#Preview("Backups") {
    SetupAssistantView()
        .environmentObject(AppState.preview(.needsSetup(step: .backups)))
}
#endif
