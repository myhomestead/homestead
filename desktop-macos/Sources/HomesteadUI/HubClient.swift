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

    public func restoreBackupFromFolder(folderURL: URL, setupCode: String, recoveryKey: String) async throws {
        _ = try await rawRequest(
            "POST",
            path: "/v1/homestead:restoreFromFolder",
            body: ["folder": folderURL.path],
            extraHeaders: [
                "X-Setup-Code": setupCode,
                "X-Recovery-Key": recoveryKey,
            ]
        )
    }

    // MARK: - Apps & Samples

    public func listApps() async throws -> [InstalledApp] {
        let res: InstalledAppsResponse = try await request("GET", path: "/v1/apps")
        return res.results
    }

    public func installRegistryApp(id: String) async throws {
        let encoded = id.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? id
        _ = try await rawRequest("POST", path: "/v1/registry/\(encoded):install", body: [:])
    }

    public func seedSampleData() async throws {
        _ = try await rawRequest("POST", path: "/v1/homestead:seedSampleData", body: [:])
    }

    public func stats() async throws -> HomesteadStats {
        try await request("GET", path: "/v1/homestead/stats")
    }

    // MARK: - Backups & Storage

    public func backupSettings() async throws -> BackupSettings {
        try await request("GET", path: "/v1/homestead/backup-settings")
    }

    public func updateBackupSettings(folder: String?, enabled: Bool?) async throws -> BackupSettings {
        var body: [String: Any] = [:]
        if let folder { body["folder"] = folder }
        if let enabled { body["enabled"] = enabled }
        return try await request("PATCH", path: "/v1/homestead/backup-settings", body: body)
    }

    public func createRecoveryKey() async throws -> String {
        let res: RecoveryKeyResponse = try await request("POST", path: "/v1/homestead:createRecoveryKey", body: [:])
        return res.recoveryKey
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

    public func appStorageSettings() async throws -> AppStorageSettings {
        try await request("GET", path: "/v1/homestead/app-storage-settings")
    }

    // MARK: - Helpers

    public static func idFromName(_ name: String) -> String {
        let lower = name.lowercased()
        var out = ""
        var prevDash = false
        for scalar in lower.unicodeScalars {
            if (scalar >= "a" && scalar <= "z") || (scalar >= "0" && scalar <= "9") {
                out.unicodeScalars.append(scalar)
                prevDash = false
            } else if !prevDash && !out.isEmpty {
                out.append("-")
                prevDash = true
            }
        }
        while out.hasSuffix("-") { out.removeLast() }
        if out.isEmpty { return "admin" }
        if let first = out.unicodeScalars.first, !(first >= "a" && first <= "z") {
            out = "p-\(out)"
        }
        return String(out.prefix(63))
    }
}
