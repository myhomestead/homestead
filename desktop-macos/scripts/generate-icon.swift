#!/usr/bin/env swift
import AppKit
import Foundation

// Renders a multi-resolution macOS .iconset for Homestead using CoreGraphics + SF Symbols.
// Usage: swift generate-icon.swift <output-dir.iconset>

guard CommandLine.arguments.count > 1 else {
    fputs("Usage: generate-icon.swift <output.iconset>\n", stderr)
    exit(1)
}

let outputDir = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
try FileManager.default.createDirectory(at: outputDir, withIntermediateDirectories: true)

func renderIcon(pixels: Int) -> Data? {
    let size = CGFloat(pixels)
    guard let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil,
        pixelsWide: pixels,
        pixelsHigh: pixels,
        bitsPerSample: 8,
        samplesPerPixel: 4,
        hasAlpha: true,
        isPlanar: false,
        colorSpaceName: .deviceRGB,
        bytesPerRow: 0,
        bitsPerPixel: 0
    ) else { return nil }

    NSGraphicsContext.saveGraphicsState()
    guard let ctx = NSGraphicsContext(bitmapImageRep: rep) else { return nil }
    NSGraphicsContext.current = ctx
    let cg = ctx.cgContext

    // Standard macOS Big Sur+ icon inset (~9.7% margin around squircle)
    let inset = size * 0.098
    let iconRect = CGRect(x: inset, y: inset, width: size - inset * 2, height: size - inset * 2)
    let cornerRadius = iconRect.width * 0.225
    let squircle = CGPath(roundedRect: iconRect, cornerWidth: cornerRadius, cornerHeight: cornerRadius, transform: nil)

    // Soft ambient drop shadow
    cg.saveGState()
    cg.setShadow(
        offset: CGSize(width: 0, height: -size * 0.018),
        blur: size * 0.036,
        color: NSColor(calibratedWhite: 0, alpha: 0.28).cgColor
    )
    cg.addPath(squircle)
    cg.setFillColor(NSColor(calibratedRed: 0.16, green: 0.44, blue: 0.30, alpha: 1).cgColor)
    cg.fillPath()
    cg.restoreGState()

    // Warm forest-green gradient clipped to squircle
    cg.saveGState()
    cg.addPath(squircle)
    cg.clip()

    let colorSpace = CGColorSpaceCreateDeviceRGB()
    let colors = [
        NSColor(calibratedRed: 0.24, green: 0.57, blue: 0.39, alpha: 1).cgColor,
        NSColor(calibratedRed: 0.14, green: 0.40, blue: 0.27, alpha: 1).cgColor,
    ] as CFArray
    if let gradient = CGGradient(colorsSpace: colorSpace, colors: colors, locations: [0.0, 1.0]) {
        cg.drawLinearGradient(
            gradient,
            start: CGPoint(x: iconRect.midX, y: iconRect.maxY),
            end: CGPoint(x: iconRect.midX, y: iconRect.minY),
            options: []
        )
    }

    // Subtle top specular highlight
    let highlightColors = [
        NSColor(calibratedWhite: 1, alpha: 0.22).cgColor,
        NSColor(calibratedWhite: 1, alpha: 0.0).cgColor,
    ] as CFArray
    if let highlight = CGGradient(colorsSpace: colorSpace, colors: highlightColors, locations: [0.0, 1.0]) {
        cg.drawLinearGradient(
            highlight,
            start: CGPoint(x: iconRect.midX, y: iconRect.maxY),
            end: CGPoint(x: iconRect.midX, y: iconRect.midY),
            options: []
        )
    }
    cg.restoreGState()

    // Crisp inner rim highlight
    cg.saveGState()
    let borderRect = iconRect.insetBy(dx: max(0.5, size * 0.006), dy: max(0.5, size * 0.006))
    let borderPath = CGPath(roundedRect: borderRect, cornerWidth: cornerRadius * 0.96, cornerHeight: cornerRadius * 0.96, transform: nil)
    cg.addPath(borderPath)
    cg.setStrokeColor(NSColor(calibratedWhite: 1, alpha: 0.24).cgColor)
    cg.setLineWidth(max(1.0, size * 0.012))
    cg.strokePath()
    cg.restoreGState()

    // Crisp white house.fill symbol centered inside the squircle
    let symbolConfig = NSImage.SymbolConfiguration(pointSize: iconRect.width * 0.44, weight: .semibold)
    if let baseSymbol = NSImage(systemSymbolName: "house.fill", accessibilityDescription: nil)?
        .withSymbolConfiguration(symbolConfig) {
        let tinted = NSImage(size: baseSymbol.size, flipped: false) { rect in
            NSColor.white.set()
            baseSymbol.draw(in: rect)
            rect.fill(using: .sourceIn)
            return true
        }
        let drawSize = tinted.size
        let drawRect = CGRect(
            x: iconRect.midX - drawSize.width / 2,
            y: iconRect.midY - drawSize.height / 2 + size * 0.005,
            width: drawSize.width,
            height: drawSize.height
        )
        cg.saveGState()
        cg.setShadow(
            offset: CGSize(width: 0, height: -size * 0.012),
            blur: size * 0.025,
            color: NSColor(calibratedWhite: 0, alpha: 0.22).cgColor
        )
        tinted.draw(in: drawRect)
        cg.restoreGState()
    }

    NSGraphicsContext.restoreGraphicsState()
    return rep.representation(using: .png, properties: [:])
}

let entries: [(String, Int)] = [
    ("icon_16x16.png", 16),
    ("icon_16x16@2x.png", 32),
    ("icon_32x32.png", 32),
    ("icon_32x32@2x.png", 64),
    ("icon_128x128.png", 128),
    ("icon_128x128@2x.png", 256),
    ("icon_256x256.png", 256),
    ("icon_256x256@2x.png", 512),
    ("icon_512x512.png", 512),
    ("icon_512x512@2x.png", 1024),
]

for (filename, px) in entries {
    guard let png = renderIcon(pixels: px) else {
        fputs("Failed to render \(filename)\n", stderr)
        exit(1)
    }
    try png.write(to: outputDir.appendingPathComponent(filename))
}
