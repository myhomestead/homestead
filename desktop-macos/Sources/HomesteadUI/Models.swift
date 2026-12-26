import Foundation

// MARK: - Homestead Server API Models

public struct HomesteadInfo: Decodable, Sendable, Equatable {
    public let displayName: String?
    public let origin: String?
    public let setupComplete: Bool

    enum CodingKeys: String, CodingKey {
        case displayName = "display_name"
        case origin
        case setupComplete = "setup_complete"
    }

    public init(
        displayName: String? = nil,
        origin: String? = nil,
        setupComplete: Bool = false
    ) {
        self.displayName = displayName
        self.origin = origin
        self.setupComplete = setupComplete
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

// MARK: - Proposals & Real-Time Events

public struct ProposalChangeSummary: Decodable, Sendable, Equatable {
    public let op: String
    public let collection: String?
    public let path: String?
    public let name: String?
    public let actionId: String?

    enum CodingKeys: String, CodingKey {
        case op, collection, path, name
        case actionId = "action_id"
    }

    public init(
        op: String,
        collection: String? = nil,
        path: String? = nil,
        name: String? = nil,
        actionId: String? = nil
    ) {
        self.op = op
        self.collection = collection
        self.path = path
        self.name = name
        self.actionId = actionId
    }
}

public struct ProposalSummary: Decodable, Identifiable, Sendable, Equatable {
    public let id: String
    public let path: String
    public let status: String
    public let title: String
    public let reason: String
    public let policyReason: String
    public let proposedBy: String
    public let targetOwner: String
    public let decidedBy: String?
    public let decisionNote: String?
    public let changes: [ProposalChangeSummary]
    public let createTime: String
    public let updateTime: String
    public let expireTime: String

    enum CodingKeys: String, CodingKey {
        case id, path, status, title, reason, changes
        case policyReason = "policy_reason"
        case proposedBy = "proposed_by"
        case targetOwner = "target_owner"
        case decidedBy = "decided_by"
        case decisionNote = "decision_note"
        case createTime = "create_time"
        case updateTime = "update_time"
        case expireTime = "expire_time"
    }

    public init(
        id: String,
        path: String? = nil,
        status: String = "pending",
        title: String,
        reason: String = "",
        policyReason: String = "",
        proposedBy: String = "apps/agent",
        targetOwner: String = "household",
        decidedBy: String? = nil,
        decisionNote: String? = nil,
        changes: [ProposalChangeSummary] = [],
        createTime: String = "",
        updateTime: String = "",
        expireTime: String = ""
    ) {
        self.id = id
        self.path = path ?? "proposals/\(id)"
        self.status = status
        self.title = title
        self.reason = reason
        self.policyReason = policyReason
        self.proposedBy = proposedBy
        self.targetOwner = targetOwner
        self.decidedBy = decidedBy
        self.decisionNote = decisionNote
        self.changes = changes
        self.createTime = createTime
        self.updateTime = updateTime
        self.expireTime = expireTime
    }

    public var notificationSubtitle: String {
        let proposer = proposedBy.isEmpty ? "An agent" : proposedBy
        if changes.count > 1 {
            return "\(proposer) · \(changes.count) changes"
        }
        return proposer
    }

    public var notificationBody: String {
        let trimmedReason = reason.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedReason.isEmpty {
            return trimmedReason
        }
        let trimmedPolicy = policyReason.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedPolicy.isEmpty {
            return "Requires approval (\(trimmedPolicy))"
        }
        return "Review this proposal in Homestead."
    }
}

public struct ProposalListResponse: Decodable, Sendable {
    public let results: [ProposalSummary]

    public init(results: [ProposalSummary] = []) {
        self.results = results
    }
}

public struct ProposalDecisionResponse: Decodable, Sendable {
    public let proposal: ProposalSummary

    public init(proposal: ProposalSummary) {
        self.proposal = proposal
    }
}

public struct ProposalChangeEvent: Decodable, Sendable, Equatable {
    public let op: String
    public let path: String
    public let collection: String
    public let id: String
    public let cursor: String?
    public let record: ProposalSummary

    public init(
        op: String = "upsert",
        path: String,
        collection: String = "proposals",
        id: String,
        cursor: String? = nil,
        record: ProposalSummary
    ) {
        self.op = op
        self.path = path
        self.collection = collection
        self.id = id
        self.cursor = cursor
        self.record = record
    }
}

public protocol ProposalNotifying: Sendable {
    func configure(
        onApprove: @escaping @Sendable (String) async -> Void,
        onReject: @escaping @Sendable (String) async -> Void,
        onOpenInbox: @escaping @Sendable () async -> Void
    ) async
    func requestAuthorizationIfNeeded() async
    func notifyNewProposal(_ proposal: ProposalSummary) async
    func removeNotification(forProposalID id: String) async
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
    func listProposals(status: String?, maxPageSize: Int) async throws -> ProposalListResponse
    func approveProposal(id: String, note: String?, force: Bool) async throws -> ProposalDecisionResponse
    func rejectProposal(id: String, reason: String?) async throws -> ProposalDecisionResponse
    func streamProposalEvents(since: String?) async throws -> AsyncThrowingStream<ProposalChangeEvent, Error>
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
