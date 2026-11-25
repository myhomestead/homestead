import AppKit
import SwiftUI
import XCTest
@testable import HomesteadUI

@MainActor
final class SnapshotRenderTests: XCTestCase {
    private var snapshotOutputDir: URL? {
        guard let raw = ProcessInfo.processInfo.environment["HOMESTEAD_WRITE_SNAPSHOTS"], !raw.isEmpty else {
            return nil
        }
        return URL(fileURLWithPath: raw, isDirectory: true)
    }

    private func renderToPNG<V: View>(_ view: V, size: NSSize?, name: String) throws -> Data {
        let hosting = NSHostingView(rootView: view)
        let targetSize = size ?? hosting.fittingSize
        hosting.frame = NSRect(origin: .zero, size: targetSize)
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

        if let outDir = snapshotOutputDir {
            try FileManager.default.createDirectory(at: outDir, withIntermediateDirectories: true)
            try png.write(to: outDir.appendingPathComponent("\(name).png"), options: .atomic)
        }
        return png
    }

    func testQRCodeAndRecoveryKitPDFRender() throws {
        let qr = QRCodeView.generateImage(from: "http://192.168.1.42:8787/i/inv_test#secret", size: 152)
        XCTAssertNotNil(qr)
        XCTAssertEqual(qr?.size.width, 152)

        let pdf = RecoveryKeyPrinter.makePDFData(for: "HOME-7K4P-9X2M-Q8VN-3T6R")
        XCTAssertGreaterThan(pdf.count, 1024)
        XCTAssertEqual(String(data: pdf.prefix(5), encoding: .ascii), "%PDF-")

        if let outDir = snapshotOutputDir {
            try FileManager.default.createDirectory(at: outDir, withIntermediateDirectories: true)
            try pdf.write(to: outDir.appendingPathComponent("recovery-kit.pdf"), options: .atomic)
        }
    }

    func testPrimaryViewsRenderWithoutCrashing() throws {
        let cases: [(String, AnyView, NSSize?)] = [
            ("menubar-running", AnyView(MenuBarView().environmentObject(AppState.preview(.running))), nil),
            ("menubar-needs-setup", AnyView(MenuBarView().environmentObject(AppState.preview(.needsSetup(step: .welcome)))), nil),
            ("menubar-error", AnyView(MenuBarView().environmentObject(AppState.preview(.error("Hub failed to bind.")))), nil),
            ("setup-welcome", AnyView(SetupAssistantView().environmentObject(AppState.preview(.needsSetup(step: .welcome)))), NSSize(width: 540, height: 530)),
            ("setup-apps", AnyView(SetupAssistantView().environmentObject(AppState.preview(.needsSetup(step: .apps)))), NSSize(width: 540, height: 530)),
            ("setup-assistant", AnyView(SetupAssistantView().environmentObject(AppState.preview(.needsSetup(step: .assistant)))), NSSize(width: 540, height: 530)),
            ("setup-phone", AnyView(SetupAssistantView().environmentObject(AppState.preview(.needsSetup(step: .phone)))), NSSize(width: 540, height: 530)),
            ("setup-phone-connected", AnyView(SetupAssistantView().environmentObject(AppState.preview(.phoneConnected))), NSSize(width: 540, height: 530)),
            ("setup-backups", AnyView(SetupAssistantView().environmentObject(AppState.preview(.needsSetup(step: .backups)))), NSSize(width: 540, height: 530)),
            ("settings", AnyView(SettingsView().environmentObject(AppState.preview(.running))), NSSize(width: 500, height: 390)),
            ("hub-logs", AnyView(HubLogsView().environmentObject(AppState.preview(.running))), NSSize(width: 620, height: 400)),
        ]

        for (name, view, size) in cases {
            let png = try renderToPNG(view, size: size, name: name)
            XCTAssertGreaterThan(png.count, 500, "Expected non-trivial PNG output for \(name)")
        }
    }
}
