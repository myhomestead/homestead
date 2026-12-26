import Foundation
import XCTest
@testable import HomesteadUI

final class ModelsTests: XCTestCase {
    func testHomesteadInfoDecoding() throws {
        let json = """
        {
          "display_name": "Ellis Homestead",
          "origin": "https://api.example.com",
          "setup_complete": true
        }
        """
        let info = try JSONDecoder().decode(HomesteadInfo.self, from: Data(json.utf8))
        XCTAssertEqual(info.displayName, "Ellis Homestead")
        XCTAssertEqual(info.origin, "https://api.example.com")
        XCTAssertTrue(info.setupComplete)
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

    func testProposalChangeEventDecoding() throws {
        let json = """
        {
          "op": "upsert",
          "path": "proposals/pr_abc",
          "collection": "proposals",
          "id": "pr_abc",
          "cursor": "42",
          "record": {
            "id": "pr_abc",
            "path": "proposals/pr_abc",
            "status": "pending",
            "title": "Approve laptop purchase",
            "reason": "Needed for onboarding",
            "policy_reason": "actor.is_agent",
            "proposed_by": "apps/buyer-agent",
            "target_owner": "household",
            "changes": [
              { "op": "record_create", "collection": "expenses" }
            ],
            "create_time": "2026-12-25T10:00:00Z",
            "update_time": "2026-12-25T10:00:00Z",
            "expire_time": "2027-01-08T10:00:00Z"
          }
        }
        """
        let event = try JSONDecoder().decode(ProposalChangeEvent.self, from: Data(json.utf8))
        XCTAssertEqual(event.id, "pr_abc")
        XCTAssertEqual(event.cursor, "42")
        XCTAssertEqual(event.record.title, "Approve laptop purchase")
        XCTAssertEqual(event.record.notificationSubtitle, "apps/buyer-agent")
        XCTAssertEqual(event.record.notificationBody, "Needed for onboarding")
    }
}
