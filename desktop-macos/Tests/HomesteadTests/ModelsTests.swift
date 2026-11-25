import Foundation
import XCTest
@testable import HomesteadUI

final class ModelsTests: XCTestCase {
    func testHomesteadInfoDecoding() throws {
        let json = """
        {
          "display_name": "Ellis Homestead",
          "setup_complete": true,
          "remote_access": "tailscale",
          "lan_origin": "http://ellis.local:8787",
          "lan_ip_origin": "http://192.168.1.42:8787",
          "lan_ip": "192.168.1.42",
          "tailscale_origin": "https://ellis.tail123.ts.net"
        }
        """
        let info = try JSONDecoder().decode(HomesteadInfo.self, from: Data(json.utf8))
        XCTAssertEqual(info.displayName, "Ellis Homestead")
        XCTAssertTrue(info.setupComplete)
        XCTAssertEqual(info.remoteAccess, "tailscale")
        XCTAssertEqual(info.lanOrigin, "http://ellis.local:8787")
        XCTAssertEqual(info.lanIPOrigin, "http://192.168.1.42:8787")
        XCTAssertEqual(info.lanIP, "192.168.1.42")
        XCTAssertEqual(info.tailscaleOrigin, "https://ellis.tail123.ts.net")
    }

    func testInviteBestPhoneEndpointPriority() throws {
        // 1. Remote wins when phones_can_reach is true
        let remote = InviteResponse(
            id: "inv_1",
            person: "people/alex",
            inviteLink: "https://home.example.com/i/inv_1#sec",
            phonesCanReach: true,
            lanInviteLink: "http://ellis.local:8787/i/inv_1#sec",
            lanIPInviteLink: "http://192.168.1.42:8787/i/inv_1#sec",
            maxDevices: 5
        )
        XCTAssertEqual(remote.bestPhoneEndpoint.mode, .remote)
        XCTAssertEqual(remote.bestPhoneEndpoint.url, "https://home.example.com/i/inv_1#sec")

        // 2. Direct LAN IP preferred over mDNS when not remotely reachable
        let lanIP = InviteResponse(
            id: "inv_2",
            person: "people/alex",
            inviteLink: "http://localhost:8787/i/inv_2#sec",
            phonesCanReach: false,
            lanInviteLink: "http://ellis.local:8787/i/inv_2#sec",
            lanIPInviteLink: "http://192.168.1.42:8787/i/inv_2#sec",
            maxDevices: 5
        )
        XCTAssertEqual(lanIP.bestPhoneEndpoint.mode, .lanIP)
        XCTAssertEqual(lanIP.bestPhoneEndpoint.url, "http://192.168.1.42:8787/i/inv_2#sec")

        // 3. Falls back to mDNS when no LAN IP
        let mdns = InviteResponse(
            id: "inv_3",
            person: "people/alex",
            inviteLink: "http://localhost:8787/i/inv_3#sec",
            phonesCanReach: false,
            lanInviteLink: "http://ellis.local:8787/i/inv_3#sec",
            lanIPInviteLink: nil,
            maxDevices: 5
        )
        XCTAssertEqual(mdns.bestPhoneEndpoint.mode, .lanMDNS)
        XCTAssertEqual(mdns.bestPhoneEndpoint.url, "http://ellis.local:8787/i/inv_3#sec")

        // 4. Local-only when neither remote nor LAN links exist
        let localOnly = InviteResponse(
            id: "inv_4",
            person: "people/alex",
            inviteLink: "http://localhost:8787/i/inv_4#sec",
            phonesCanReach: false,
            lanInviteLink: nil,
            lanIPInviteLink: "",
            maxDevices: 5
        )
        XCTAssertEqual(localOnly.bestPhoneEndpoint.mode, .localOnly)
        XCTAssertNil(localOnly.bestPhoneEndpoint.url)
    }

    func testBackupAndStatsDecoding() throws {
        let backupJSON = """
        {
          "results": [
            {
              "name": "homestead-2026-11-24.hsbackup",
              "path": "/tmp/homestead-2026-11-24.hsbackup",
              "create_time": "2026-11-24T12:00:00Z",
              "homestead": "Ellis Homestead",
              "size_bytes": 1048576
            }
          ],
          "folder": "/tmp",
          "last_backup_time": "2026-11-24T12:00:00Z"
        }
        """
        let list = try JSONDecoder().decode(BackupListResponse.self, from: Data(backupJSON.utf8))
        XCTAssertEqual(list.results.count, 1)
        XCTAssertEqual(list.results[0].sizeBytes, 1_048_576)
        XCTAssertEqual(list.lastBackupTime, "2026-11-24T12:00:00Z")

        let verifyJSON = """
        {
          "ok": true,
          "backup_name": "homestead-2026-11-24.hsbackup",
          "size_bytes": 1048576,
          "decrypted_ok": true,
          "detail": "Verified"
        }
        """
        let verify = try JSONDecoder().decode(BackupVerifyResponse.self, from: Data(verifyJSON.utf8))
        XCTAssertTrue(verify.ok)
        XCTAssertEqual(verify.decryptedOK, true)
    }

    func testIdFromName() {
        XCTAssertEqual(HubClient.idFromName("Alex Stephen"), "alex-stephen")
        XCTAssertEqual(HubClient.idFromName("  June   O'Connor! "), "june-o-connor")
        XCTAssertEqual(HubClient.idFromName("12345").hasPrefix("person-"), true)
        XCTAssertEqual(HubClient.idFromName("   ").hasPrefix("person-"), true)
        XCTAssertLessThanOrEqual(
            HubClient.idFromName("A very long household administrator display name that exceeds limit").count,
            32
        )
    }

    func testFormatters() {
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        let recent = ISO8601DateFormatter().string(from: now.addingTimeInterval(-15))
        XCTAssertEqual(HomesteadFormatters.relativeTime(fromISO8601: recent, now: now), "just now")

        XCTAssertNotNil(HomesteadFormatters.parseISO8601("2026-11-24T12:34:56.789Z"))
        XCTAssertNotNil(HomesteadFormatters.parseISO8601("2026-11-24T12:34:56Z"))
        XCTAssertNil(HomesteadFormatters.relativeTime(fromISO8601: nil, now: now))
        XCTAssertNil(HomesteadFormatters.relativeTime(fromISO8601: "", now: now))

        XCTAssertEqual(HomesteadFormatters.byteCount(nil), "—")
        XCTAssertFalse(HomesteadFormatters.byteCount(2_048_000).isEmpty)
    }
}
