import Foundation

// MARK: - Homestead Server API Models

public struct HomesteadInfo: Decodable, Sendable, Equatable {
    public let displayName: String?
    public let origin: String?
    public let lanOrigin: String?
    public let tailscaleOrigin: String?
    public let remoteAccess: String?
    public let setupComplete: Bool
    public let frontDoor: FrontDoorSummary?

    enum CodingKeys: String, CodingKey {
        case displayName = "display_name"
        case origin
        case lanOrigin = "lan_origin"
        case tailscaleOrigin = "tailscale_origin"
        case remoteAccess = "remote_access"
        case setupComplete = "setup_complete"
        case frontDoor = "front_door"
    }

    public init(
        displayName: String? = nil,
        origin: String? = nil,
        lanOrigin: String? = nil,
        tailscaleOrigin: String? = nil,
        remoteAccess: String? = nil,
        setupComplete: Bool = false,
        frontDoor: FrontDoorSummary? = nil
    ) {
        self.displayName = displayName
        self.origin = origin
        self.lanOrigin = lanOrigin
        self.tailscaleOrigin = tailscaleOrigin
        self.remoteAccess = remoteAccess
        self.setupComplete = setupComplete
        self.frontDoor = frontDoor
    }
}

public struct FrontDoorSummary: Decodable, Sendable, Equatable {
    public let origin: String?
    public let status: String?

    public init(origin: String? = nil, status: String? = nil) {
        self.origin = origin
        self.status = status
    }
}

public struct CurrentSession: Decodable, Sendable, Equatable {
    public let principal: String
    public let role: String?
    public let displayName: String?

    enum CodingKeys: String, CodingKey {
        case principal, role
        case displayName = "display_name"
    }

    public init(principal: String, role: String? = nil, displayName: String? = nil) {
        self.principal = principal
        self.role = role
        self.displayName = displayName
    }
}

public struct SuperuserSummary: Decodable, Sendable, Equatable {
    public let id: String
    public let path: String
    public let email: String
    public let displayName: String?

    enum CodingKeys: String, CodingKey {
        case id, path, email
        case displayName = "display_name"
    }

    public init(id: String, path: String, email: String, displayName: String? = nil) {
        self.id = id
        self.path = path
        self.email = email
        self.displayName = displayName
    }
}

public struct IssuedToken: Decodable, Sendable {
    public let token: String
    public let principal: String?
    public let superuser: SuperuserSummary?

    public var effectivePrincipal: String? {
        principal ?? superuser?.path
    }

    public init(token: String, principal: String? = nil, superuser: SuperuserSummary? = nil) {
        self.token = token
        self.principal = principal
        self.superuser = superuser
    }
}

public struct HomesteadStats: Decodable, Sendable {
    public let collections: [String: Int]?
    public let apps: Int?
    public let openProposals: Int?
    public let files: Int?

    enum CodingKeys: String, CodingKey {
        case collections, apps, files
        case openProposals = "open_proposals"
    }

    public init(
        collections: [String: Int]? = nil,
        apps: Int? = nil,
        openProposals: Int? = nil,
        files: Int? = nil
    ) {
        self.collections = collections
        self.apps = apps
        self.openProposals = openProposals
        self.files = files
    }
}

public struct BackupSettings: Decodable, Sendable {
    public let enabled: Bool
    public let folder: String?
    public let recoveryKeySet: Bool

    enum CodingKeys: String, CodingKey {
        case enabled, folder
        case recoveryKeySet = "recovery_key_set"
    }

    public init(enabled: Bool = false, folder: String? = nil, recoveryKeySet: Bool = false) {
        self.enabled = enabled
        self.folder = folder
        self.recoveryKeySet = recoveryKeySet
    }
}

public struct BackupEntry: Decodable, Identifiable, Sendable {
    public var id: String { name }
    public let name: String
    public let createTime: String?
    public let sizeBytes: Int64?

    enum CodingKeys: String, CodingKey {
        case name
        case createTime = "create_time"
        case sizeBytes = "size_bytes"
    }

    public init(name: String, createTime: String? = nil, sizeBytes: Int64? = nil) {
        self.name = name
        self.createTime = createTime
        self.sizeBytes = sizeBytes
    }
}

public struct BackupListResponse: Decodable, Sendable {
    public let results: [BackupEntry]

    public init(results: [BackupEntry] = []) {
        self.results = results
    }
}

public struct BackupVerifyResponse: Decodable, Sendable {
    public let ok: Bool
    public let detail: String?

    public init(ok: Bool, detail: String? = nil) {
        self.ok = ok
        self.detail = detail
    }
}

public struct RecoveryKeyResponse: Decodable, Sendable {
    public let recoveryKey: String

    enum CodingKeys: String, CodingKey {
        case recoveryKey = "recovery_key"
    }
}

public struct ProblemDetail: Decodable, Sendable {
    public let title: String?
    public let detail: String?
}

// MARK: - Launch Options

public struct DevLaunchOptions: Sendable, Equatable {
    public var openQuickStartOnLaunch: Bool
    public var openLogsOnLaunch: Bool

    public init(openQuickStartOnLaunch: Bool = false, openLogsOnLaunch: Bool = false) {
        self.openQuickStartOnLaunch = openQuickStartOnLaunch
        self.openLogsOnLaunch = openLogsOnLaunch
    }

    public static func current(arguments: [String] = ProcessInfo.processInfo.arguments) -> DevLaunchOptions {
        DevLaunchOptions(
            openQuickStartOnLaunch: arguments.contains("--open-setup") || arguments.contains("--open-quickstart"),
            openLogsOnLaunch: arguments.contains("--open-logs")
        )
    }
}

// MARK: - Server API Protocol

public protocol HubAPI: Sendable {
    func setToken(_ token: String?) async
    func getHomestead() async throws -> HomesteadInfo
    func bootstrapSuperuser(
        setupCode: String,
        email: String,
        password: String,
        displayName: String?,
        homesteadName: String?
    ) async throws -> IssuedToken
    func localSignIn(localKey: String) async throws -> IssuedToken
    func currentSession() async throws -> CurrentSession
    func restoreBackup(fileURL: URL, setupCode: String, recoveryKey: String) async throws
    func restoreBackupFromFolder(folderURL: URL, setupCode: String, recoveryKey: String) async throws
    func stats() async throws -> HomesteadStats
    func backupSettings() async throws -> BackupSettings
    func updateBackupSettings(folder: String?, enabled: Bool?) async throws -> BackupSettings
    func createRecoveryKey() async throws -> String
    func runBackupNow() async throws
    func listBackups() async throws -> BackupListResponse
    func verifyBackup(recoveryKey: String?) async throws -> BackupVerifyResponse
}

// MARK: - Formatters

public enum Formatters {
    private static let isoFractional: ISO8601DateFormatter = {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f
    }()

    private static let isoBasic: ISO8601DateFormatter = {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime]
        return f
    }()

    public static func relativeDate(from iso: String?) -> String {
        guard let iso, !iso.isEmpty else { return "Never" }
        guard let date = isoFractional.date(from: iso) ?? isoBasic.date(from: iso) else {
            return iso
        }
        let rel = RelativeDateTimeFormatter()
        rel.unitsStyle = .abbreviated
        return rel.localizedString(for: date, relativeTo: Date())
    }
}
