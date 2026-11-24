import Foundation

// MARK: - Homestead & Auth

struct HomesteadInfo: Codable, Equatable {
    let displayName: String?
    let setupComplete: Bool
    let remoteAccess: String?
    let lanOrigin: String?
    let lanIPOrigin: String?
    let lanIP: String?
    let tailscaleOrigin: String?

    enum CodingKeys: String, CodingKey {
        case displayName = "display_name"
        case setupComplete = "setup_complete"
        case remoteAccess = "remote_access"
        case lanOrigin = "lan_origin"
        case lanIPOrigin = "lan_ip_origin"
        case lanIP = "lan_ip"
        case tailscaleOrigin = "tailscale_origin"
    }
}

struct IssuedToken: Codable {
    let token: String
    let principal: String
}

struct CurrentSession: Codable {
    let principal: String
    let displayName: String?
    let role: String?

    enum CodingKeys: String, CodingKey {
        case principal
        case displayName = "display_name"
        case role
    }
}

// MARK: - Apps & Catalog

struct InstalledApp: Codable, Identifiable, Equatable {
    let id: String
    let displayName: String
    let description: String?
    let hasPages: Bool?
    let url: String?

    enum CodingKeys: String, CodingKey {
        case id
        case displayName = "display_name"
        case description
        case hasPages = "has_pages"
        case url
    }
}

struct InstalledAppsResponse: Codable {
    let results: [InstalledApp]
}

struct ExampleApp: Codable, Identifiable {
    let id: String
    let displayName: String
    let description: String?

    enum CodingKeys: String, CodingKey {
        case id
        case displayName = "display_name"
        case description
    }
}

struct ExamplesResponse: Codable {
    let results: [ExampleApp]
}

struct RegistryApp: Codable, Identifiable {
    let id: String
    let kind: String?
    let displayName: String?
    let summary: String?
    let links: RegistryLinks?

    enum CodingKeys: String, CodingKey {
        case id
        case kind
        case displayName = "display_name"
        case summary
        case links
    }
}

struct RegistryLinks: Codable {
    let homepage: String?
    let ios: String?
    let android: String?
}

struct RegistryResponse: Codable {
    let apps: [RegistryApp]?
    let offline: Bool?
}

struct CatalogItem: Identifiable, Equatable {
    let id: String
    let displayName: String
    let summary: String
    let isNative: Bool
    let externalURL: URL?
    let isFallbackExample: Bool
}

// MARK: - People, Invites & Onboarding

struct PersonRecord: Codable, Identifiable {
    let id: String
    let displayName: String
    let role: String?

    enum CodingKeys: String, CodingKey {
        case id
        case displayName = "display_name"
        case role
    }
}

struct InviteResponse: Codable, Equatable {
    let id: String
    let person: String
    let inviteLink: String
    let phonesCanReach: Bool
    let lanInviteLink: String?
    let lanIPInviteLink: String?
    let maxDevices: Int?

    enum CodingKeys: String, CodingKey {
        case id
        case person
        case inviteLink = "invite_link"
        case phonesCanReach = "phones_can_reach"
        case lanInviteLink = "lan_invite_link"
        case lanIPInviteLink = "lan_ip_invite_link"
        case maxDevices = "max_devices"
    }

    enum ReachabilityMode: Equatable {
        case remote
        case lanIP
        case lanMDNS
        case localOnly
    }

    var bestPhoneEndpoint: (url: String?, mode: ReachabilityMode) {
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

struct OnboardingSession: Codable, Identifiable {
    let id: String
    let displayName: String?
    let principal: String?
    let invite: String?

    enum CodingKeys: String, CodingKey {
        case id
        case displayName = "display_name"
        case principal
        case invite
    }
}

struct OnboardingInvite: Codable, Identifiable {
    let id: String
    let claimedDevices: Int?

    enum CodingKeys: String, CodingKey {
        case id
        case claimedDevices = "claimed_devices"
    }
}

struct OnboardingEvents: Codable {
    let recentSessions: [OnboardingSession]?
    let invites: [OnboardingInvite]?

    enum CodingKeys: String, CodingKey {
        case recentSessions = "recent_sessions"
        case invites
    }
}

// MARK: - Tailscale & Backups

struct TailscaleStatus: Codable, Equatable {
    let active: Bool?
    let running: Bool?
    let origin: String?
}

struct SuggestedFolder: Codable, Identifiable, Equatable {
    let name: String
    let path: String
    var id: String { path }
}

struct BackupSettings: Codable, Equatable {
    let enabled: Bool
    let folder: String
    let recoveryKeySet: Bool
    let suggestedFolders: [SuggestedFolder]?

    enum CodingKeys: String, CodingKey {
        case enabled
        case folder
        case recoveryKeySet = "recovery_key_set"
        case suggestedFolders = "suggested_folders"
    }
}

struct BackupFileEntry: Codable, Identifiable, Equatable {
    let name: String
    let path: String?
    let createTime: String?
    let homestead: String?
    let sizeBytes: UInt64?

    var id: String { name }

    enum CodingKeys: String, CodingKey {
        case name
        case path
        case createTime = "create_time"
        case homestead
        case sizeBytes = "size_bytes"
    }
}

struct BackupListResponse: Codable, Equatable {
    let results: [BackupFileEntry]
    let folder: String?
    let lastBackupTime: String?

    enum CodingKeys: String, CodingKey {
        case results
        case folder
        case lastBackupTime = "last_backup_time"
    }
}

struct BackupVerifyResponse: Codable, Equatable {
    let ok: Bool
    let backupName: String?
    let sizeBytes: UInt64?
    let decryptedOK: Bool?
    let detail: String?

    enum CodingKeys: String, CodingKey {
        case ok
        case backupName = "backup_name"
        case sizeBytes = "size_bytes"
        case decryptedOK = "decrypted_ok"
        case detail
    }
}

struct HomesteadStats: Codable, Equatable {
    let apps: Int?
    let openProposals: Int?
    let pendingNotifications: Int?
    let files: Int?

    enum CodingKeys: String, CodingKey {
        case apps
        case openProposals = "open_proposals"
        case pendingNotifications = "pending_notifications"
        case files
    }
}

struct RecoveryKeyResponse: Codable {
    let recoveryKey: String

    enum CodingKeys: String, CodingKey {
        case recoveryKey = "recovery_key"
    }
}

struct ProblemDetail: Codable {
    let title: String?
    let detail: String?
}

// MARK: - Formatting Helpers

enum HomesteadFormatters {
    static func parseISO8601(_ value: String) -> Date? {
        let withFrac = ISO8601DateFormatter()
        withFrac.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = withFrac.date(from: value) {
            return date
        }
        let plain = ISO8601DateFormatter()
        plain.formatOptions = [.withInternetDateTime]
        return plain.date(from: value)
    }

    static func relativeTime(fromISO8601 value: String?) -> String? {
        guard let value, !value.isEmpty, let date = parseISO8601(value) else {
            return nil
        }
        let elapsed = Date().timeIntervalSince(date)
        if elapsed < 60 {
            return "just now"
        }
        let fmt = RelativeDateTimeFormatter()
        fmt.unitsStyle = .abbreviated
        return fmt.localizedString(for: date, relativeTo: Date())
    }

    static func byteCount(_ bytes: UInt64?) -> String {
        guard let bytes else { return "—" }
        return ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file)
    }
}
