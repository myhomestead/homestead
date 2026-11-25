import AppKit
import CoreImage
import CoreImage.CIFilterBuiltins
import SwiftUI
import UniformTypeIdentifiers

/// Crisp, Retina-sharp native QR code rendered via CoreImage.
struct QRCodeView: View {
    let string: String
    var size: CGFloat = 152

    private static let context = CIContext()

    var body: some View {
        Group {
            if let image = Self.generateImage(from: string, size: size) {
                Image(nsImage: image)
                    .interpolation(.none)
                    .resizable()
                    .scaledToFit()
            } else {
                Image(systemName: "qrcode")
                    .font(.system(size: 48))
                    .foregroundStyle(.secondary)
            }
        }
        .frame(width: size, height: size)
        .padding(10)
        .background(Color.white)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .stroke(Color.black.opacity(0.08), lineWidth: 1)
        )
        .shadow(color: .black.opacity(0.06), radius: 6, y: 2)
    }

    static func generateImage(from text: String, size: CGFloat) -> NSImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"

        guard let output = filter.outputImage else { return nil }
        let scale = max(1, floor((size * 2) / output.extent.width))
        let transformed = output.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
        guard let cgImage = context.createCGImage(transformed, from: transformed.extent) else {
            return nil
        }
        return NSImage(cgImage: cgImage, size: NSSize(width: size, height: size))
    }
}

// MARK: - Typeset Emergency Recovery Kit (Print & Save PDF)

private struct EmergencyRecoveryKitView: View {
    let recoveryKey: String
    let macName: String
    let createdDate: String

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            HStack(spacing: 14) {
                HomesteadEmblem(size: 44)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Homestead Emergency Recovery Kit")
                        .font(.system(size: 20, weight: .semibold))
                        .foregroundStyle(.black)
                    Text("Created \(createdDate) on \(macName)")
                        .font(.system(size: 11))
                        .foregroundStyle(Color(white: 0.42))
                }
                Spacer()
            }

            Rectangle()
                .fill(Color(white: 0.88))
                .frame(height: 1)

            Text("Keep this sheet somewhere safe—like a fireproof box, folder, or password manager. It is the only way to unlock your encrypted Homestead backups if you lose access to this Mac.")
                .font(.system(size: 12.5))
                .foregroundStyle(Color(white: 0.25))
                .fixedSize(horizontal: false, vertical: true)

            VStack(alignment: .leading, spacing: 8) {
                Text("RECOVERY KEY")
                    .font(.system(size: 10, weight: .semibold))
                    .tracking(1.2)
                    .foregroundStyle(Color(white: 0.42))

                Text(recoveryKey)
                    .font(.system(size: 17, weight: .bold, design: .monospaced))
                    .foregroundStyle(.black)
                    .frame(maxWidth: .infinity, alignment: .center)
                    .padding(.vertical, 16)
                    .padding(.horizontal, 12)
                    .background(Color(white: 0.96))
                    .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .stroke(Color(white: 0.82), lineWidth: 1)
                    )
            }

            HStack(alignment: .center, spacing: 18) {
                if let qr = QRCodeView.generateImage(from: recoveryKey, size: 108) {
                    Image(nsImage: qr)
                        .interpolation(.none)
                        .resizable()
                        .frame(width: 108, height: 108)
                        .padding(6)
                        .background(Color.white)
                        .overlay(
                            RoundedRectangle(cornerRadius: 6, style: .continuous)
                                .stroke(Color(white: 0.85), lineWidth: 1)
                        )
                }

                VStack(alignment: .leading, spacing: 6) {
                    Text("How to restore")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(.black)
                    Text("1. Open Homestead on a new or wiped Mac.\n2. Click \"Restore from Backup…\" (or double-click your latest .hsbackup file).\n3. Enter the recovery key above to decrypt your data, files, apps, and family accounts.")
                        .font(.system(size: 11.5))
                        .foregroundStyle(Color(white: 0.30))
                        .lineSpacing(3)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }

            Spacer(minLength: 16)

            Text("Homestead · Private family server running on your Mac")
                .font(.system(size: 10))
                .foregroundStyle(Color(white: 0.55))
        }
        .padding(36)
        .frame(width: 540, height: 640, alignment: .topLeading)
        .background(Color.white)
        .environment(\.colorScheme, .light)
    }
}

/// Prints or saves a typeset Emergency Recovery Kit using macOS native print/PDF APIs.
@MainActor
enum RecoveryKeyPrinter {
    private static func makeKitView(recoveryKey: String) -> EmergencyRecoveryKitView {
        let macName = Host.current().localizedName ?? "this Mac"
        let dateFormatter = DateFormatter()
        dateFormatter.dateStyle = .long
        dateFormatter.timeStyle = .none
        let dateString = dateFormatter.string(from: Date())

        return EmergencyRecoveryKitView(
            recoveryKey: recoveryKey,
            macName: macName,
            createdDate: dateString
        )
    }

    private static func makeKitHostingView(recoveryKey: String) -> NSView {
        let hosting = NSHostingView(rootView: makeKitView(recoveryKey: recoveryKey))
        hosting.frame = NSRect(x: 0, y: 0, width: 540, height: 640)
        hosting.layoutSubtreeIfNeeded()
        return hosting
    }

    static func makePDFData(for recoveryKey: String) -> Data {
        let renderer = ImageRenderer(content: makeKitView(recoveryKey: recoveryKey))
        renderer.scale = 2.0

        let pdfData = NSMutableData()
        guard let consumer = CGDataConsumer(data: pdfData as CFMutableData) else {
            return Data()
        }

        renderer.render { size, draw in
            var box = CGRect(origin: .zero, size: size)
            guard let pdfContext = CGContext(consumer: consumer, mediaBox: &box, nil) else { return }
            pdfContext.beginPDFPage(nil)
            draw(pdfContext)
            pdfContext.endPDFPage()
            pdfContext.closePDF()
        }
        return pdfData as Data
    }

    static func printKey(_ recoveryKey: String) {
        let view = makeKitHostingView(recoveryKey: recoveryKey)
        let printInfo = (NSPrintInfo.shared.copy() as? NSPrintInfo) ?? NSPrintInfo.shared
        printInfo.topMargin = 36
        printInfo.bottomMargin = 36
        printInfo.leftMargin = 36
        printInfo.rightMargin = 36
        printInfo.isHorizontallyCentered = true
        printInfo.isVerticallyCentered = false

        let op = NSPrintOperation(view: view, printInfo: printInfo)
        op.showsPrintPanel = true
        op.showsProgressPanel = true
        op.run()
    }

    static func savePDF(_ recoveryKey: String) {
        let pdfData = makePDFData(for: recoveryKey)

        let panel = NSSavePanel()
        panel.allowedContentTypes = [.pdf]
        panel.nameFieldStringValue = "Homestead-Recovery-Kit.pdf"
        panel.prompt = "Save PDF"
        panel.canCreateDirectories = true

        let writeHandler: (NSApplication.ModalResponse) -> Void = { response in
            guard response == .OK, let url = panel.url else { return }
            try? pdfData.write(to: url, options: .atomic)
            Haptics.tap(.levelChange)
        }

        if let window = NSApp.keyWindow ?? NSApp.windows.first(where: { $0.isVisible && $0.canBecomeKey }) {
            panel.beginSheetModal(for: window, completionHandler: writeHandler)
        } else {
            panel.begin(completionHandler: writeHandler)
        }
    }
}

#if DEBUG
#Preview("QR Code") {
    QRCodeView(string: "http://192.168.1.42:8787/i/inv_demo#token", size: 152)
        .padding()
}

#Preview("Emergency Recovery Kit") {
    EmergencyRecoveryKitView(
        recoveryKey: "HOME-7K4P-9X2M-Q8VN-3T6R",
        macName: "Alex's MacBook Pro",
        createdDate: "November 24, 2026"
    )
}
#endif
