import Foundation

public enum HubAPIError: LocalizedError, Sendable {
    case invalidResponse
    case server(status: Int, message: String)

    public var errorDescription: String? {
        switch self {
        case .invalidResponse:
            return "Could not reach your Homestead."
        case .server(_, let message):
            return message
        }
    }
}

public actor HubClient: HubAPI {
    public let baseURL: URL
    private var bearerToken: String?
    private let session: URLSession

    public init(baseURL: URL = HubProcess.baseURL) {
        self.baseURL = baseURL
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 15
        config.timeoutIntervalForResource = 60
        self.session = URLSession(configuration: config)
    }

    public func setToken(_ token: String?) {
        self.bearerToken = token
    }

    // MARK: - Core HTTP

    private func request<T: Decodable>(
        _ method: String,
        path: String,
        body: [String: Any]? = nil,
        extraHeaders: [String: String] = [:]
    ) async throws -> T {
        let data = try await rawRequest(method, path: path, body: body, extraHeaders: extraHeaders)
        return try JSONDecoder().decode(T.self, from: data)
    }

    @discardableResult
    private func rawRequest(
        _ method: String,
        path: String,
        body: [String: Any]? = nil,
        rawBody: Data? = nil,
        extraHeaders: [String: String] = [:]
    ) async throws -> Data {
        guard let url = URL(string: path, relativeTo: baseURL) else {
            throw HubAPIError.invalidResponse
        }
        var req = URLRequest(url: url)
        req.httpMethod = method
        req.setValue("1", forHTTPHeaderField: "X-Homestead-Request")
        if let token = bearerToken {
            req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        for (k, v) in extraHeaders {
            req.setValue(v, forHTTPHeaderField: k)
        }
        if let body {
            req.setValue("application/json", forHTTPHeaderField: "Content-Type")
            req.httpBody = try JSONSerialization.data(withJSONObject: body)
        } else if let rawBody {
            req.httpBody = rawBody
        }

        let (data, response) = try await session.data(for: req)
        guard let http = response as? HTTPURLResponse else {
            throw HubAPIError.invalidResponse
        }
        guard (200..<300).contains(http.statusCode) else {
            if let problem = try? JSONDecoder().decode(ProblemDetail.self, from: data),
               let detail = problem.detail ?? problem.title {
                throw HubAPIError.server(status: http.statusCode, message: detail)
            }
            let text = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
            throw HubAPIError.server(
                status: http.statusCode,
                message: (text?.isEmpty == false ? text! : "Request failed (\(http.statusCode))")
            )
        }
        return data
    }

    // MARK: - Setup & Auth

    public func getHomestead() async throws -> HomesteadInfo {
        try await request("GET", path: "/v1/homestead")
    }

    public func completeSetup(setupCode: String, displayName: String, homesteadName: String) async throws -> IssuedToken {
        let adminID = Self.idFromName(displayName)
        let cleanHome = homesteadName.trimmingCharacters(in: .whitespacesAndNewlines)
        let issued: IssuedToken = try await request("POST", path: "/v1/homestead:setup", body: [
            "setup_code": setupCode,
            "homestead_name": cleanHome.isEmpty ? "Homestead" : cleanHome,
            "admin_id": adminID,
            "display_name": displayName,
        ])
        self.bearerToken = issued.token
        return issued
    }

    public func updateHomestead(displayName: String?, emblem: String?, accentColor: String?) async throws -> HomesteadInfo {
        var body: [String: Any] = [:]
        if let displayName, !displayName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            body["display_name"] = displayName.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        if let emblem, !emblem.isEmpty {
            body["emblem"] = emblem
        }
        if let accentColor, !accentColor.isEmpty {
            body["accent_color"] = accentColor
        }
        return try await request("PATCH", path: "/v1/homestead", body: body)
    }

    public func createAppWish(title: String) async throws {
        let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        _ = try await rawRequest("POST", path: "/v1/agent-tasks", body: [
            "kind": "build_app",
            "title": trimmed,
            "detail": trimmed,
            "context": ["source": "macos-setup"],
        ])
    }

    public func localSignIn(localKey: String) async throws -> IssuedToken {
        let issued: IssuedToken = try await request("POST", path: "/v1/sessions:localSignIn", body: [
            "key": localKey,
        ])
        self.bearerToken = issued.token
        return issued
    }

    public func currentSession() async throws -> CurrentSession {
        try await request("GET", path: "/v1/sessions/current")
    }

    public func restoreBackup(fileURL: URL, setupCode: String, recoveryKey: String) async throws {
        let data = try Data(contentsOf: fileURL)
        _ = try await rawRequest(
            "POST",
            path: "/v1/homestead:restore",
            rawBody: data,
            extraHeaders: [
                "X-Setup-Code": setupCode,
                "X-Recovery-Key": recoveryKey,
            ]
        )
    }

    // MARK: - Apps

    public func listApps() async throws -> [InstalledApp] {
        let res: InstalledAppsResponse = try await request("GET", path: "/v1/apps")
        return res.results
    }

    public func listCatalog() async -> [CatalogItem] {
        if let registry: RegistryResponse = try? await request("GET", path: "/v1/registry"),
           let apps = registry.apps, !apps.isEmpty {
            return apps.map { app in
                let rawURL = app.links?.homepage ?? app.links?.ios ?? app.links?.android
                return CatalogItem(
                    id: app.id,
                    displayName: app.displayName ?? app.id,
                    summary: app.summary ?? "",
                    isNative: app.kind == "native",
                    externalURL: rawURL.flatMap(URL.init(string:)),
                    isFallbackExample: false
                )
            }
        }
        if let examples: ExamplesResponse = try? await request("GET", path: "/v1/examples") {
            return examples.results.map { ex in
                CatalogItem(
                    id: ex.id,
                    displayName: ex.displayName,
                    summary: ex.description ?? "",
                    isNative: false,
                    externalURL: nil,
                    isFallbackExample: true
                )
            }
        }
        return []
    }

    public func installCatalogItem(_ item: CatalogItem) async throws {
        if item.isFallbackExample {
            _ = try await rawRequest("POST", path: "/v1/apps:installExample", body: ["id": item.id])
        } else {
            let encoded = item.id.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? item.id
            _ = try await rawRequest("POST", path: "/v1/registry/\(encoded):install", body: [:])
        }
    }

    // MARK: - Phone, Invites & Network

    public func createInvite(person: String) async throws -> InviteResponse {
        try await request("POST", path: "/v1/invites", body: ["person": person])
    }

    public func createPerson(displayName: String, role: String) async throws -> PersonRecord {
        let id = Self.idFromName(displayName)
        let encoded = id.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? id
        return try await request("POST", path: "/v1/people?id=\(encoded)", body: [
            "display_name": displayName,
            "role": role,
        ])
    }

    public func onboardingEvents() async throws -> OnboardingEvents {
        try await request("GET", path: "/v1/homestead/onboarding-events")
    }

    public func tailscaleStatus() async throws -> TailscaleStatus {
        try await request("GET", path: "/v1/homestead/tailscale")
    }

    public func enableTailscale() async throws {
        _ = try await rawRequest("POST", path: "/v1/homestead/tailscale:enable", body: [:])
    }

    public func connectSharedFrontDoor(uri: String, name: String) async throws {
        _ = try await rawRequest("POST", path: "/v1/homestead/front-door:setUp", body: [
            "provider": "shared",
            "connect_uri": uri,
            "name": name,
        ])
    }

    // MARK: - App Storage

    public func appStorageSettings() async throws -> AppStorageSettings {
        try await request("GET", path: "/v1/homestead/app-storage-settings")
    }

    public func updateAppStorageSettings(folder: String) async throws -> AppStorageSettings {
        try await request("PATCH", path: "/v1/homestead/app-storage-settings", body: ["folder": folder])
    }

    // MARK: - Backups & Recovery

    public func backupSettings() async throws -> BackupSettings {
        try await request("GET", path: "/v1/homestead/backup-settings")
    }

    public func createRecoveryKey() async throws -> String {
        let res: RecoveryKeyResponse = try await request("POST", path: "/v1/homestead:createRecoveryKey", body: [:])
        return res.recoveryKey
    }

    public func updateBackupSettings(folder: String?, enabled: Bool) async throws -> BackupSettings {
        var body: [String: Any] = ["enabled": enabled]
        if let folder, !folder.isEmpty {
            body["folder"] = folder
        }
        return try await request("PATCH", path: "/v1/homestead/backup-settings", body: body)
    }

    public func runBackupNow() async throws {
        _ = try await rawRequest("POST", path: "/v1/homestead:backup", body: [:])
    }

    public func listBackups() async throws -> BackupListResponse {
        try await request("GET", path: "/v1/backups")
    }

    public func verifyBackup(recoveryKey: String? = nil) async throws -> BackupVerifyResponse {
        var body: [String: Any] = [:]
        if let recoveryKey, !recoveryKey.isEmpty {
            body["recovery_key"] = recoveryKey
        }
        return try await request("POST", path: "/v1/homestead:verifyBackup", body: body)
    }

    public func stats() async throws -> HomesteadStats {
        try await request("GET", path: "/v1/homestead/stats")
    }

    // MARK: - AI Assistants & OAuth

    public func agentHarnesses() async throws -> AgentHarnessesStatus {
        try await request("GET", path: "/v1/homestead/agent-harnesses")
    }

    public func setDefaultAgent(_ agentID: String) async throws -> AgentHarnessesStatus {
        try await request("PATCH", path: "/v1/homestead/agent-harnesses", body: [
            "default_agent": agentID,
        ])
    }

    public func startChatGptSignIn(forceConsent: Bool = false) async throws -> ChatGptSignInStart {
        let body: [String: Any] = forceConsent ? ["force_consent": true] : [:]
        return try await request("POST", path: "/v1/homestead/ai-settings/openai-signin:start", body: body)
    }

    public func chatGptSignInStatus() async throws -> ChatGptSignInStatus {
        try await request("GET", path: "/v1/homestead/ai-settings/openai-signin")
    }

    // MARK: - Helpers

    public static func idFromName(_ name: String) -> String {
        let lowered = name.lowercased()
        var out = ""
        var lastDash = true
        for scalar in lowered.unicodeScalars {
            if CharacterSet.alphanumerics.contains(scalar) && scalar.isASCII {
                out.unicodeScalars.append(scalar)
                lastDash = false
            } else if !lastDash && !out.isEmpty {
                out.append("-")
                lastDash = true
            }
            if out.count >= 32 { break }
        }
        let trimmed = out.trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        guard let first = trimmed.first, first.isASCII && first.isLetter else {
            return "person-\(String(UUID().uuidString.prefix(6)).lowercased())"
        }
        return trimmed
    }
}
