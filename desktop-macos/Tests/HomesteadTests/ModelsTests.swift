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
          "collections": { "people": 2, "documents": 3 },
          "apps": 3,
          "files": 5,
          "sample_data_count": 10
        }
        """
        let stats = try JSONDecoder().decode(HomesteadStats.self, from: Data(statsJSON.utf8))
        XCTAssertEqual(stats.apps, 3)
        XCTAssertEqual(stats.files, 5)
        XCTAssertEqual(stats.sampleDataCount, 10)
    }

    func testIdFromName() {
        XCTAssertEqual(HubClient.idFromName("Alex Stephen"), "alex-stephen")
        XCTAssertEqual(HubClient.idFromName("  June   O'Connor! "), "june-o-connor")
        XCTAssertEqual(HubClient.idFromName("12345"), "p-12345")
        XCTAssertEqual(HubClient.idFromName("   "), "admin")
    }

    func testRelativeDateFormatter() {
        XCTAssertEqual(Formatters.relativeDate(from: nil), "Never")
        XCTAssertEqual(Formatters.relativeDate(from: ""), "Never")
        XCTAssertFalse(Formatters.relativeDate(from: "2026-11-24T12:00:00Z").isEmpty)
    }
}
