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
    private let streamSession: URLSession

    public init(baseURL: URL = HubProcess.baseURL) {
        self.baseURL = baseURL
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 15
        config.timeoutIntervalForResource = 60
        self.session = URLSession(configuration: config)

        let streamConfig = URLSessionConfiguration.ephemeral
        streamConfig.timeoutIntervalForRequest = 60
        streamConfig.timeoutIntervalForResource = 0
        self.streamSession = URLSession(configuration: streamConfig)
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

    public func bootstrapSuperuser(
        setupCode: String,
        email: String,
        password: String,
        displayName: String?,
        homesteadName: String?
    ) async throws -> IssuedToken {
        var body: [String: Any] = [
            "setup_code": setupCode,
            "email": email.trimmingCharacters(in: .whitespacesAndNewlines),
            "password": password,
            "set_cookie": false,
        ]
        if let displayName = displayName?.trimmingCharacters(in: .whitespacesAndNewlines),
           !displayName.isEmpty {
            body["display_name"] = displayName
        }
        if let homesteadName = homesteadName?.trimmingCharacters(in: .whitespacesAndNewlines),
           !homesteadName.isEmpty {
            body["homestead_name"] = homesteadName
        }
        let issued: IssuedToken = try await request("POST", path: "/v1/superusers:bootstrap", body: body)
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

    public func stats() async throws -> HomesteadStats {
        try await request("GET", path: "/v1/homestead/stats")
    }

    // MARK: - Backups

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

    // MARK: - Proposals

    public func listProposals(status: String? = "pending", maxPageSize: Int = 50) async throws -> ProposalListResponse {
        var query: [String] = ["max_page_size=\(maxPageSize)"]
        if let status, !status.isEmpty,
           let encoded = status.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) {
            query.append("status=\(encoded)")
        }
        return try await request("GET", path: "/v1/proposals?\(query.joined(separator: "&"))")
    }

    public func approveProposal(id: String, note: String? = nil, force: Bool = false) async throws -> ProposalDecisionResponse {
        let bareID = id.hasPrefix("proposals/") ? String(id.dropFirst("proposals/".count)) : id
        var body: [String: Any] = ["force": force]
        if let note, !note.isEmpty {
            body["note"] = note
        }
        return try await request("POST", path: "/v1/proposals/\(bareID):approve", body: body)
    }

    public func rejectProposal(id: String, reason: String? = nil) async throws -> ProposalDecisionResponse {
        let bareID = id.hasPrefix("proposals/") ? String(id.dropFirst("proposals/".count)) : id
        var body: [String: Any] = [:]
        if let reason, !reason.isEmpty {
            body["reason"] = reason
        }
        return try await request("POST", path: "/v1/proposals/\(bareID):reject", body: body)
    }

    public func streamProposalEvents(since: String? = nil) async throws -> AsyncThrowingStream<ProposalChangeEvent, Error> {
        guard let url = URL(string: "/v1/changes:stream?collections=proposals", relativeTo: baseURL) else {
            throw HubAPIError.invalidResponse
        }
        var req = URLRequest(url: url)
        req.httpMethod = "GET"
        req.setValue("1", forHTTPHeaderField: "X-Homestead-Request")
        req.setValue("text/event-stream", forHTTPHeaderField: "Accept")
        if let token = bearerToken {
            req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        if let since, !since.isEmpty {
            req.setValue(since, forHTTPHeaderField: "Last-Event-ID")
        }

        let (bytes, response) = try await streamSession.bytes(for: req)
        guard let http = response as? HTTPURLResponse else {
            throw HubAPIError.invalidResponse
        }
        guard (200..<300).contains(http.statusCode) else {
            throw HubAPIError.server(status: http.statusCode, message: "Proposal stream failed (\(http.statusCode))")
        }

        return AsyncThrowingStream { continuation in
            let task = Task.detached {
                var eventName = ""
                var dataLines: [String] = []
                let decoder = JSONDecoder()

                func flushFrame() throws {
                    guard !dataLines.isEmpty else {
                        eventName = ""
                        return
                    }
                    let payload = dataLines.joined(separator: "\n")
                    let currentEvent = eventName
                    eventName = ""
                    dataLines.removeAll(keepingCapacity: true)

                    if currentEvent == "error" {
                        throw HubAPIError.server(status: 401, message: "Proposal stream interrupted")
                    }
                    if currentEvent == "upsert" || currentEvent.isEmpty {
                        if let data = payload.data(using: .utf8),
                           let decoded = try? decoder.decode(ProposalChangeEvent.self, from: data) {
                            continuation.yield(decoded)
                        }
                    }
                }

                do {
                    for try await rawLine in bytes.lines {
                        let line = rawLine.hasSuffix("\r") ? String(rawLine.dropLast()) : rawLine
                        if line.isEmpty {
                            try flushFrame()
                            continue
                        }
                        if line.hasPrefix(":") {
                            continue
                        }
                        if let value = line.split(separator: ":", maxSplits: 1).dropFirst().first {
                            let field = String(line.prefix(while: { $0 != ":" }))
                            let trimmed = value.hasPrefix(" ") ? String(value.dropFirst()) : String(value)
                            switch field {
                            case "event":
                                eventName = trimmed
                            case "data":
                                dataLines.append(trimmed)
                            default:
                                break
                            }
                        }
                    }
                    try flushFrame()
                    continuation.finish()
                } catch {
                    continuation.finish(throwing: error)
                }
            }
            continuation.onTermination = { _ in
                task.cancel()
            }
        }
    }
}
