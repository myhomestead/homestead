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
          "tailscale_origin": "https://ellis.tail123.ts.net"
        }
        """
        let info = try JSONDecoder().decode(HomesteadInfo.self, from: Data(json.utf8))
        XCTAssertEqual(info.displayName, "Ellis Homestead")
        XCTAssertTrue(info.setupComplete)
        XCTAssertEqual(info.remoteAccess, "tailscale")
        XCTAssertEqual(info.lanOrigin, "http://ellis.local:8787")
        XCTAssertEqual(info.tailscaleOrigin, "https://ellis.tail123.ts.net")
    }

    func testBackupAndStatsDecoding() throws {
        let backupJSON = """
        {
          "results": [
            {
              "name": "homestead-2026-11-24.hsbackup",
              "create_time": "2026-11-24T12:00:00Z",
              "size_bytes": 1048576
            }
          ]
        }
        """
        let list = try JSONDecoder().decode(BackupListResponse.self, from: Data(backupJSON.utf8))
        XCTAssertEqual(list.results.count, 1)
        XCTAssertEqual(list.results[0].sizeBytes, 1_048_576)

        let statsJSON = """
        {
          "collections": { "users": 2, "tasks": 3 },
          "apps": 3,
          "open_proposals": 1,
          "files": 5
        }
        """
        let stats = try JSONDecoder().decode(HomesteadStats.self, from: Data(statsJSON.utf8))
        XCTAssertEqual(stats.apps, 3)
        XCTAssertEqual(stats.openProposals, 1)
        XCTAssertEqual(stats.files, 5)
    }

    func testBootstrapTokenDecoding() throws {
        let tokenJSON = """
        {
          "token": "hsx_abc123",
          "superuser": {
            "id": "su01",
            "path": "superusers/su01",
            "email": "admin@example.com",
            "display_name": "Admin"
          }
        }
        """
        let issued = try JSONDecoder().decode(IssuedToken.self, from: Data(tokenJSON.utf8))
        XCTAssertEqual(issued.token, "hsx_abc123")
        XCTAssertEqual(issued.effectivePrincipal, "superusers/su01")
        XCTAssertEqual(issued.superuser?.email, "admin@example.com")
    }

    func testRelativeDateFormatter() {
        XCTAssertEqual(Formatters.relativeDate(from: nil), "Never")
        XCTAssertEqual(Formatters.relativeDate(from: ""), "Never")
        XCTAssertFalse(Formatters.relativeDate(from: "2026-11-24T12:00:00Z").isEmpty)
    }
}
