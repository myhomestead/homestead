import AppKit
import CoreImage
import CoreImage.CIFilterBuiltins
import SwiftUI

/// Crisp, Retina-sharp native QR code rendered via CoreImage.
struct QRCodeView: View {
    let string: String
    var size: CGFloat = 152

    private static let context = CIContext()

    var body: some View {
        Group {
            if let image = generateQR(from: string) {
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
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .stroke(Color.black.opacity(0.08), lineWidth: 1)
        )
    }

    private func generateQR(from text: String) -> NSImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"

        guard let output = filter.outputImage else { return nil }
        let scale = max(1, floor((size * 2) / output.extent.width))
        let transformed = output.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
        guard let cgImage = Self.context.createCGImage(transformed, from: transformed.extent) else {
            return nil
        }
        return NSImage(cgImage: cgImage, size: NSSize(width: size, height: size))
    }
}

/// Prints a clean emergency recovery sheet using macOS's native print dialog.
@MainActor
enum RecoveryKeyPrinter {
    static func printKey(_ recoveryKey: String) {
        let textView = NSTextView(frame: NSRect(x: 0, y: 0, width: 468, height: 300))
        let body = NSMutableAttributedString()

        body.append(NSAttributedString(
            string: "Homestead — Emergency Recovery Key\n\n",
            attributes: [
                .font: NSFont.systemFont(ofSize: 18, weight: .semibold),
                .foregroundColor: NSColor.black,
            ]
        ))
        body.append(NSAttributedString(
            string: "Keep this sheet somewhere safe. It is the only way to unlock your encrypted backups or regain access if you lose every device.\n\n",
            attributes: [
                .font: NSFont.systemFont(ofSize: 12),
                .foregroundColor: NSColor.darkGray,
            ]
        ))
        body.append(NSAttributedString(
            string: "\(recoveryKey)\n",
            attributes: [
                .font: NSFont.monospacedSystemFont(ofSize: 16, weight: .bold),
                .foregroundColor: NSColor.black,
            ]
        ))

        textView.textStorage?.setAttributedString(body)
        textView.sizeToFit()

        let printInfo = NSPrintInfo.shared
        printInfo.topMargin = 72
        printInfo.bottomMargin = 72
        printInfo.leftMargin = 72
        printInfo.rightMargin = 72

        let op = NSPrintOperation(view: textView, printInfo: printInfo)
        op.showsPrintPanel = true
        op.showsProgressPanel = true
        op.run()
    }
}
