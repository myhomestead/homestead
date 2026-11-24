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
