import Foundation

// MARK: - Homestead & Auth

public struct FrontDoorSummary: Codable, Equatable, Sendable {
    public let origin: String?
    public let state: String?
    public let provider: String?

    public init(origin: String? = nil, state: String? = nil, provider: String? = nil) {
        self.origin = origin
        self.state = state
        self.provider = provider
    }
}

public struct HomesteadInfo: Codable, Equatable, Sendable {
    public let displayName: String?
    public let emblem: String?
    public let accentColor: String?
    public let setupComplete: Bool
    public let remoteAccess: String?
    public let lanOrigin: String?
    public let lanIPOrigin: String?
    public let lanIP: String?
    public let tailscaleOrigin: String?
    public let frontDoor: FrontDoorSummary?

    public init(
        displayName: String?,
        emblem: String? = nil,
        accentColor: String? = nil,
        setupComplete: Bool,
        remoteAccess: String?,
        lanOrigin: String?,
        lanIPOrigin: String?,
        lanIP: String?,
        tailscaleOrigin: String?,
        frontDoor: FrontDoorSummary? = nil
    ) {
        self.displayName = displayName
        self.emblem = emblem
        self.accentColor = accentColor
        self.setupComplete = setupComplete
        self.remoteAccess = remoteAccess
        self.lanOrigin = lanOrigin
        self.lanIPOrigin = lanIPOrigin
        self.lanIP = lanIP
        self.tailscaleOrigin = tailscaleOrigin
        self.frontDoor = frontDoor
    }

    enum CodingKeys: String, CodingKey {
        case displayName = "display_name"
        case emblem
        case accentColor = "accent_color"
        case setupComplete = "setup_complete"
        case remoteAccess = "remote_access"
        case lanOrigin = "lan_origin"
        case lanIPOrigin = "lan_ip_origin"
        case lanIP = "lan_ip"
        case tailscaleOrigin = "tailscale_origin"
        case frontDoor = "front_door"
    }
}

public struct IssuedToken: Codable, Sendable {
    public let token: String
    public let principal: String

    public init(token: String, principal: String) {
        self.token = token
        self.principal = principal
    }
}

public struct CurrentSession: Codable, Sendable {
    public let principal: String
    public let displayName: String?
    public let role: String?

    public init(principal: String, displayName: String?, role: String?) {
        self.principal = principal
        self.displayName = displayName
        self.role = role
    }

    enum CodingKeys: String, CodingKey {
        case principal
        case displayName = "display_name"
        case role
    }
}

// MARK: - Apps & Catalog

public struct InstalledApp: Codable, Identifiable, Equatable, Sendable {
    public let id: String
    public let displayName: String
    public let description: String?
    public let hasPages: Bool?
    public let url: String?

    public init(id: String, displayName: String, description: String?, hasPages: Bool?, url: String?) {
        self.id = id
        self.displayName = displayName
        self.description = description
        self.hasPages = hasPages
        self.url = url
    }

    enum CodingKeys: String, CodingKey {
        case id
        case displayName = "display_name"
        case description
        case hasPages = "has_pages"
        case url
    }
}

public struct InstalledAppsResponse: Codable, Sendable {
    public let results: [InstalledApp]

    public init(results: [InstalledApp]) {
        self.results = results
    }
}

public struct ExampleApp: Codable, Identifiable, Sendable {
    public let id: String
    public let displayName: String
    public let description: String?

    enum CodingKeys: String, CodingKey {
        case id
        case displayName = "display_name"
        case description
    }
}

public struct ExamplesResponse: Codable, Sendable {
    public let results: [ExampleApp]
}

public struct RegistryApp: Codable, Identifiable, Sendable {
    public let id: String
    public let kind: String?
    public let displayName: String?
    public let summary: String?
    public let links: RegistryLinks?

    enum CodingKeys: String, CodingKey {
        case id
        case kind
        case displayName = "display_name"
        case summary
        case links
    }
}

public struct RegistryLinks: Codable, Sendable {
    public let homepage: String?
    public let ios: String?
    public let android: String?
}

public struct RegistryResponse: Codable, Sendable {
    public let apps: [RegistryApp]?
    public let offline: Bool?
}

public struct CatalogItem: Identifiable, Equatable, Sendable {
    public let id: String
    public let displayName: String
    public let summary: String
    public let isNative: Bool
    public let externalURL: URL?
    public let isFallbackExample: Bool

    public init(
        id: String,
        displayName: String,
        summary: String,
        isNative: Bool,
        externalURL: URL?,
        isFallbackExample: Bool
    ) {
        self.id = id
        self.displayName = displayName
        self.summary = summary
        self.isNative = isNative
        self.externalURL = externalURL
        self.isFallbackExample = isFallbackExample
    }
}

// MARK: - People, Invites & Onboarding

public struct PersonRecord: Codable, Identifiable, Sendable {
    public let id: String
    public let displayName: String
    public let role: String?

    public init(id: String, displayName: String, role: String?) {
        self.id = id
        self.displayName = displayName
        self.role = role
    }

    enum CodingKeys: String, CodingKey {
        case id
        case displayName = "display_name"
        case role
    }
}

public struct InviteResponse: Codable, Equatable, Sendable {
    public let id: String
    public let person: String
    public let inviteLink: String
    public let phonesCanReach: Bool
    public let lanInviteLink: String?
    public let lanIPInviteLink: String?
    public let maxDevices: Int?

    public init(
        id: String,
        person: String,
        inviteLink: String,
        phonesCanReach: Bool,
        lanInviteLink: String?,
        lanIPInviteLink: String?,
        maxDevices: Int?
    ) {
        self.id = id
        self.person = person
        self.inviteLink = inviteLink
        self.phonesCanReach = phonesCanReach
        self.lanInviteLink = lanInviteLink
        self.lanIPInviteLink = lanIPInviteLink
        self.maxDevices = maxDevices
    }

    enum CodingKeys: String, CodingKey {
        case id
        case person
        case inviteLink = "invite_link"
        case phonesCanReach = "phones_can_reach"
        case lanInviteLink = "lan_invite_link"
        case lanIPInviteLink = "lan_ip_invite_link"
        case maxDevices = "max_devices"
    }

    public enum ReachabilityMode: Equatable, Sendable {
        case remote
        case lanIP
        case lanMDNS
        case localOnly
    }

    public var bestPhoneEndpoint: (url: String?, mode: ReachabilityMode) {
        if phonesCanReach {
            return (inviteLink, .remote)
        }
        if let ipLink = lanIPInviteLink, !ipLink.isEmpty {
            return (ipLink, .lanIP)
        }
        if let lanLink = lanInviteLink, !lanLink.isEmpty {
            return (lanLink, .lanMDNS)
        }
        return (nil, .localOnly)
    }
}

public struct OnboardingSession: Codable, Identifiable, Sendable {
    public let id: String
    public let displayName: String?
    public let principal: String?
    public let invite: String?

    public init(id: String, displayName: String?, principal: String?, invite: String?) {
        self.id = id
        self.displayName = displayName
        self.principal = principal
        self.invite = invite
    }

    enum CodingKeys: String, CodingKey {
        case id
        case displayName = "display_name"
        case principal
        case invite
    }
}

public struct OnboardingInvite: Codable, Identifiable, Sendable {
    public let id: String
    public let claimedDevices: Int?

    public init(id: String, claimedDevices: Int?) {
        self.id = id
        self.claimedDevices = claimedDevices
    }

    enum CodingKeys: String, CodingKey {
        case id
        case claimedDevices = "claimed_devices"
    }
}

public struct OnboardingEvents: Codable, Sendable {
    public let recentSessions: [OnboardingSession]?
    public let invites: [OnboardingInvite]?

    public init(recentSessions: [OnboardingSession]?, invites: [OnboardingInvite]?) {
        self.recentSessions = recentSessions
        self.invites = invites
    }

    enum CodingKeys: String, CodingKey {
        case recentSessions = "recent_sessions"
        case invites
    }
}

// MARK: - Tailscale & Backups

public struct TailscaleStatus: Codable, Equatable, Sendable {
    public let active: Bool?
    public let running: Bool?
    public let origin: String?

    public init(active: Bool?, running: Bool?, origin: String?) {
        self.active = active
        self.running = running
        self.origin = origin
    }
}

public struct SuggestedFolder: Codable, Identifiable, Equatable, Sendable {
    public let name: String
    public let path: String
    public var id: String { path }

    public init(name: String, path: String) {
        self.name = name
        self.path = path
    }
}

public struct AppStorageSettings: Codable, Equatable, Sendable {
    public let folder: String
    public let defaultFolder: String
    public let isCustom: Bool
    public let skills: [String]

    public init(folder: String, defaultFolder: String, isCustom: Bool, skills: [String]) {
        self.folder = folder
        self.defaultFolder = defaultFolder
        self.isCustom = isCustom
        self.skills = skills
    }

    enum CodingKeys: String, CodingKey {
        case folder
        case defaultFolder = "default_folder"
        case isCustom = "is_custom"
        case skills
    }
}

public struct BackupSettings: Codable, Equatable, Sendable {
    public let enabled: Bool
    public let folder: String
    public let recoveryKeySet: Bool
    public let suggestedFolders: [SuggestedFolder]?

    public init(enabled: Bool, folder: String, recoveryKeySet: Bool, suggestedFolders: [SuggestedFolder]?) {
        self.enabled = enabled
        self.folder = folder
        self.recoveryKeySet = recoveryKeySet
        self.suggestedFolders = suggestedFolders
    }

    enum CodingKeys: String, CodingKey {
        case enabled
        case folder
        case recoveryKeySet = "recovery_key_set"
        case suggestedFolders = "suggested_folders"
    }
}

public struct BackupFileEntry: Codable, Identifiable, Equatable, Sendable {
    public let name: String
    public let path: String?
    public let createTime: String?
    public let homestead: String?
    public let sizeBytes: UInt64?

    public var id: String { name }

    public init(name: String, path: String?, createTime: String?, homestead: String?, sizeBytes: UInt64?) {
        self.name = name
        self.path = path
        self.createTime = createTime
        self.homestead = homestead
        self.sizeBytes = sizeBytes
    }

    enum CodingKeys: String, CodingKey {
        case name
        case path
        case createTime = "create_time"
        case homestead
        case sizeBytes = "size_bytes"
    }
}

public struct BackupListResponse: Codable, Equatable, Sendable {
    public let results: [BackupFileEntry]
    public let folder: String?
    public let lastBackupTime: String?

    public init(results: [BackupFileEntry], folder: String?, lastBackupTime: String?) {
        self.results = results
        self.folder = folder
        self.lastBackupTime = lastBackupTime
    }

    enum CodingKeys: String, CodingKey {
        case results
        case folder
        case lastBackupTime = "last_backup_time"
    }
}

public struct BackupVerifyResponse: Codable, Equatable, Sendable {
    public let ok: Bool
    public let backupName: String?
    public let sizeBytes: UInt64?
    public let decryptedOK: Bool?
    public let detail: String?

    public init(ok: Bool, backupName: String?, sizeBytes: UInt64?, decryptedOK: Bool?, detail: String?) {
        self.ok = ok
        self.backupName = backupName
        self.sizeBytes = sizeBytes
        self.decryptedOK = decryptedOK
        self.detail = detail
    }

    enum CodingKeys: String, CodingKey {
        case ok
        case backupName = "backup_name"
        case sizeBytes = "size_bytes"
        case decryptedOK = "decrypted_ok"
        case detail
    }
}

public struct HomesteadStats: Codable, Equatable, Sendable {
    public let apps: Int?
    public let openProposals: Int?
    public let pendingAppApprovals: Int?
    public let files: Int?

    public init(apps: Int?, openProposals: Int?, pendingAppApprovals: Int? = nil, files: Int?) {
        self.apps = apps
        self.openProposals = openProposals
        self.pendingAppApprovals = pendingAppApprovals
        self.files = files
    }

    enum CodingKeys: String, CodingKey {
        case apps
        case openProposals = "open_proposals"
        case pendingAppApprovals = "pending_app_approvals"
        case files
    }
}

public struct RecoveryKeyResponse: Codable, Sendable {
    public let recoveryKey: String

    enum CodingKeys: String, CodingKey {
        case recoveryKey = "recovery_key"
    }
}

public struct ProblemDetail: Codable, Sendable {
    public let title: String?
    public let detail: String?
}

// MARK: - AI Assistants & OAuth

public struct AgentHarnessItem: Codable, Identifiable, Equatable, Sendable {
    public let id: String
    public let displayName: String?
    public let runnable: Bool?
    public let installed: Bool?
    public let connected: Bool?
    public let sharingEnabled: Bool?
    public let email: String?
    public let version: String?

    public init(
        id: String,
        displayName: String?,
        runnable: Bool?,
        installed: Bool?,
        connected: Bool?,
        sharingEnabled: Bool?,
        email: String?,
        version: String?
    ) {
        self.id = id
        self.displayName = displayName
        self.runnable = runnable
        self.installed = installed
        self.connected = connected
        self.sharingEnabled = sharingEnabled
        self.email = email
        self.version = version
    }

    enum CodingKeys: String, CodingKey {
        case id
        case displayName = "display_name"
        case runnable
        case installed
        case connected
        case sharingEnabled = "sharing_enabled"
        case email
        case version
    }
}

public struct AgentHarnessesStatus: Codable, Equatable, Sendable {
    public let defaultAgent: String?
    public let mcpURL: String?
    public let connectedMCPCount: Int?
    public let harnesses: [AgentHarnessItem]

    public init(
        defaultAgent: String?,
        mcpURL: String?,
        connectedMCPCount: Int?,
        harnesses: [AgentHarnessItem]
    ) {
        self.defaultAgent = defaultAgent
        self.mcpURL = mcpURL
        self.connectedMCPCount = connectedMCPCount
        self.harnesses = harnesses
    }

    enum CodingKeys: String, CodingKey {
        case defaultAgent = "default_agent"
        case mcpURL = "mcp_url"
        case connectedMCPCount = "connected_mcp_count"
        case harnesses
    }
}

public struct ChatGptSignInStart: Codable, Equatable, Sendable {
    public let attemptID: String
    public let authorizeURL: String

    public init(attemptID: String, authorizeURL: String) {
        self.attemptID = attemptID
        self.authorizeURL = authorizeURL
    }

    enum CodingKeys: String, CodingKey {
        case attemptID = "attempt_id"
        case authorizeURL = "authorize_url"
    }
}

public struct ChatGptSignInAttempt: Codable, Equatable, Sendable {
    public let attemptID: String
    public let state: String
    public let error: String?
    public let email: String?
    public let sharingEnabled: Bool?

    public init(
        attemptID: String,
        state: String,
        error: String?,
        email: String?,
        sharingEnabled: Bool?
    ) {
        self.attemptID = attemptID
        self.state = state
        self.error = error
        self.email = email
        self.sharingEnabled = sharingEnabled
    }

    enum CodingKeys: String, CodingKey {
        case attemptID = "attempt_id"
        case state
        case error
        case email
        case sharingEnabled = "sharing_enabled"
    }
}

public struct ChatGptSignInStatus: Codable, Equatable, Sendable {
    public let connected: Bool
    public let sharingEnabled: Bool
    public let attempt: ChatGptSignInAttempt?

    public init(connected: Bool, sharingEnabled: Bool, attempt: ChatGptSignInAttempt?) {
        self.connected = connected
        self.sharingEnabled = sharingEnabled
        self.attempt = attempt
    }

    enum CodingKeys: String, CodingKey {
        case connected
        case sharingEnabled = "sharing_enabled"
        case attempt
    }
}

// MARK: - Formatting Helpers

public enum HomesteadFormatters {
    public static func parseISO8601(_ value: String) -> Date? {
        let withFrac = ISO8601DateFormatter()
        withFrac.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = withFrac.date(from: value) {
            return date
        }
        let plain = ISO8601DateFormatter()
        plain.formatOptions = [.withInternetDateTime]
        return plain.date(from: value)
    }

    public static func relativeTime(fromISO8601 value: String?, now: Date = Date()) -> String? {
        guard let value, !value.isEmpty, let date = parseISO8601(value) else {
            return nil
        }
        let elapsed = now.timeIntervalSince(date)
        if elapsed < 60 {
            return "just now"
        }
        let fmt = RelativeDateTimeFormatter()
        fmt.unitsStyle = .abbreviated
        return fmt.localizedString(for: date, relativeTo: now)
    }

    public static func byteCount(_ bytes: UInt64?) -> String {
        guard let bytes else { return "—" }
        return ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file)
    }
}
