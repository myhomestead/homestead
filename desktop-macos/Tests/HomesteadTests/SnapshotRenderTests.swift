import AppKit
import SwiftUI
import XCTest
@testable import HomesteadUI

@MainActor
final class SnapshotRenderTests: XCTestCase {
    private func renderToPNG<V: View>(_ view: V, size: NSSize, name: String) throws -> Data {
        let hosting = NSHostingView(rootView: view)
        hosting.frame = NSRect(origin: .zero, size: size)
        hosting.layoutSubtreeIfNeeded()

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            XCTFail("Failed to allocate bitmapImageRep for \(name)")
            return Data()
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else {
            XCTFail("Failed to encode PNG for \(name)")
            return Data()
        }
        return png
    }

    func testTrayAndQuickStartViewsRenderCleanly() throws {
        let runningState = AppState(hubProcess: HubProcess(), client: FakeHubAPI(), startObservers: false)
        runningState.isStarting = false
        runningState.needsSetup = false
        runningState.homestead = HomesteadInfo(
            displayName: "Ellis Homestead",
            origin: "http://localhost:8787",
            lanOrigin: "http://ellis.local:8787",
            setupComplete: true
        )
        runningState.installedApps = [
            InstalledApp(id: "documents", displayName: "Documents", version: "2.0.0", url: "http://documents.apps.localhost:8787/"),
        ]

        let setupState = AppState(hubProcess: HubProcess(), client: FakeHubAPI(), startObservers: false)
        setupState.isStarting = false
        setupState.needsSetup = true

        let cases: [(String, AnyView, NSSize)] = [
            ("menubar-running", AnyView(MenuBarView().environmentObject(runningState)), NSSize(width: 280, height: 360)),
            ("menubar-setup", AnyView(MenuBarView().environmentObject(setupState)), NSSize(width: 280, height: 260)),
            ("quickstart-setup", AnyView(QuickStartView().environmentObject(setupState)), NSSize(width: 480, height: 560)),
            ("quickstart-handoff", AnyView(QuickStartView().environmentObject(runningState)), NSSize(width: 480, height: 520)),
            ("hub-logs", AnyView(HubLogsView().environmentObject(runningState)), NSSize(width: 600, height: 380)),
        ]

        for (name, view, size) in cases {
            let png = try renderToPNG(view, size: size, name: name)
            XCTAssertGreaterThan(png.count, 500, "Expected non-trivial PNG output for \(name)")
        }
    }
}
