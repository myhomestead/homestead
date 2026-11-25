import AppKit
import SwiftUI
import UniformTypeIdentifiers

// MARK: - Brand & Visual Identity

enum HomesteadPalette {
    static let brandGreen = Color(red: 0.16, green: 0.44, blue: 0.30)
    static let brandGreenLight = Color(red: 0.22, green: 0.54, blue: 0.37)
    static let brandGradient = LinearGradient(
        colors: [brandGreenLight, brandGreen],
        startPoint: .topLeading,
        endPoint: .bottomTrailing
    )
}

public struct HomesteadAccentPreset: Identifiable, Equatable, Sendable {
    public let id: String
    public let label: String
    public let hex: String
    public let color: Color
    public let lightColor: Color
}

public enum HomesteadAppearance {
    public static let defaultEmblem = "🏡"
    public static let defaultAccentHex = "#2f6f4e"
    public static let emblems: [String] = ["🏡", "🌲", "☀️", "🐝", "🌊", "🏔️", "🌻", "🦉"]

    public static let accents: [HomesteadAccentPreset] = [
        HomesteadAccentPreset(
            id: "forest",
            label: "Forest",
            hex: "#2f6f4e",
            color: Color(red: 0.184, green: 0.435, blue: 0.306),
            lightColor: Color(red: 0.26, green: 0.56, blue: 0.40)
        ),
        HomesteadAccentPreset(
            id: "terracotta",
            label: "Terracotta",
            hex: "#b85437",
            color: Color(red: 0.722, green: 0.329, blue: 0.216),
            lightColor: Color(red: 0.84, green: 0.44, blue: 0.32)
        ),
        HomesteadAccentPreset(
            id: "ocean",
            label: "Ocean",
            hex: "#25638f",
            color: Color(red: 0.145, green: 0.388, blue: 0.561),
            lightColor: Color(red: 0.24, green: 0.52, blue: 0.72)
        ),
        HomesteadAccentPreset(
            id: "plum",
            label: "Plum",
            hex: "#6d458a",
            color: Color(red: 0.427, green: 0.271, blue: 0.541),
            lightColor: Color(red: 0.56, green: 0.38, blue: 0.69)
        ),
        HomesteadAccentPreset(
            id: "amber",
            label: "Amber",
            hex: "#a6631b",
            color: Color(red: 0.651, green: 0.388, blue: 0.106),
            lightColor: Color(red: 0.80, green: 0.52, blue: 0.20)
        ),
        HomesteadAccentPreset(
            id: "slate",
            label: "Slate",
            hex: "#3f556b",
            color: Color(red: 0.247, green: 0.333, blue: 0.420),
            lightColor: Color(red: 0.36, green: 0.47, blue: 0.58)
        ),
    ]

    public static func preset(forHex hex: String?) -> HomesteadAccentPreset {
        let norm = (hex ?? "").trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return accents.first(where: { $0.hex == norm }) ?? accents[0]
    }
}

/// The signature Homestead squircle emblem used in Welcome, About, and Emergency Recovery Kit.
struct HomesteadEmblem: View {
    var size: CGFloat = 56

    var body: some View {
        let cornerRadius = size * 0.24
        ZStack {
            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                .fill(HomesteadPalette.brandGradient)
                .overlay(
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .strokeBorder(
                            LinearGradient(
                                colors: [.white.opacity(0.32), .clear, .black.opacity(0.16)],
                                startPoint: .top,
                                endPoint: .bottom
                            ),
                            lineWidth: max(1, size * 0.02)
                        )
                )

            Image(systemName: "house.fill")
                .font(.system(size: size * 0.44, weight: .semibold))
                .foregroundStyle(.white)
                .shadow(color: .black.opacity(0.18), radius: size * 0.04, y: size * 0.02)
        }
        .frame(width: size, height: size)
        .shadow(color: HomesteadPalette.brandGreen.opacity(0.28), radius: size * 0.14, y: size * 0.06)
    }
}

/// Distinct, macOS-native colored SF Symbol badge for installed & starter apps.
struct AppIconBadge: View {
    let appID: String
    let displayName: String
    var size: CGFloat = 28

    var body: some View {
        let spec = Self.spec(for: appID, name: displayName)
        ZStack {
            RoundedRectangle(cornerRadius: size * 0.25, style: .continuous)
                .fill(spec.color.gradient)
            Image(systemName: spec.symbol)
                .font(.system(size: size * 0.48, weight: .semibold))
                .foregroundStyle(.white)
        }
        .frame(width: size, height: size)
        .shadow(color: spec.color.opacity(0.22), radius: 2, y: 1)
    }

    private struct Spec {
        let symbol: String
        let color: Color
    }

    private static func spec(for id: String, name: String) -> Spec {
        let key = "\(id) \(name)".lowercased()
        if key.contains("grocery") || key.contains("shop") || key.contains("cart") {
            return Spec(symbol: "cart.fill", color: Color(red: 0.19, green: 0.56, blue: 0.36))
        }
        if key.contains("tagger") || key.contains("tag") {
            return Spec(symbol: "tag.fill", color: Color(red: 0.85, green: 0.47, blue: 0.16))
        }
        if key.contains("receipt") || key.contains("expense") || key.contains("budget") {
            return Spec(symbol: "receipt.fill", color: Color(red: 0.22, green: 0.49, blue: 0.78))
        }
        if key.contains("document") || key.contains("file") || key.contains("vault") {
            return Spec(symbol: "doc.text.fill", color: Color(red: 0.42, green: 0.38, blue: 0.74))
        }
        if key.contains("note") || key.contains("journal") {
            return Spec(symbol: "note.text", color: Color(red: 0.86, green: 0.62, blue: 0.14))
        }
        if key.contains("calendar") || key.contains("chore") || key.contains("schedule") {
            return Spec(symbol: "calendar", color: Color(red: 0.82, green: 0.29, blue: 0.31))
        }
        if key.contains("photo") || key.contains("media") || key.contains("gallery") {
            return Spec(symbol: "photo.fill", color: Color(red: 0.24, green: 0.61, blue: 0.72))
        }
        if key.contains("recipe") || key.contains("meal") || key.contains("kitchen") {
            return Spec(symbol: "fork.knife", color: Color(red: 0.78, green: 0.36, blue: 0.25))
        }

        // Deterministic pleasant tint for custom App Studio apps
        let palette: [Color] = [
            Color(red: 0.21, green: 0.52, blue: 0.72),
            Color(red: 0.45, green: 0.39, blue: 0.72),
            Color(red: 0.20, green: 0.55, blue: 0.46),
            Color(red: 0.76, green: 0.44, blue: 0.22),
            Color(red: 0.68, green: 0.32, blue: 0.48),
        ]
        let hash = abs(id.unicodeScalars.reduce(0) { ($0 &* 31) &+ Int($1.value) })
        return Spec(symbol: "square.grid.2x2.fill", color: palette[hash % palette.count])
    }
}

// MARK: - Haptics

enum Haptics {
    static func tap(_ pattern: NSHapticFeedbackManager.FeedbackPattern = .generic) {
        NSHapticFeedbackManager.defaultPerformer.perform(pattern, performanceTime: .now)
    }
}

// MARK: - Window Craft Helpers

/// Configures the hosting NSWindow to feel like a native Apple assistant window
/// (draggable by background, optional titlebar polish).
struct WindowConfigurator: NSViewRepresentable {
    var movableByBackground: Bool = true
    var titlebarAppearsTransparent: Bool = true

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        DispatchQueue.main.async {
            guard let window = view.window else { return }
            window.isMovableByWindowBackground = movableByBackground
            window.titlebarAppearsTransparent = titlebarAppearsTransparent
        }
        return view
    }

    func updateNSView(_ nsView: NSView, context: Context) {}
}

// MARK: - Sheet-Attached Finder Panels

@MainActor
enum OpenPanelHelper {
    static func chooseFolder(
        prompt: String = "Choose Folder",
        message: String? = nil,
        completion: @escaping (URL?) -> Void
    ) {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        panel.prompt = prompt
        panel.message = message
        present(panel, completion: completion)
    }

    static func chooseBackupFile(completion: @escaping (URL?) -> Void) {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Choose Backup"
        if let type = UTType(filenameExtension: "hsbackup") {
            panel.allowedContentTypes = [type, .data]
        }
        present(panel, completion: completion)
    }

    private static func present(_ panel: NSOpenPanel, completion: @escaping (URL?) -> Void) {
        if let window = NSApp.keyWindow ?? NSApp.windows.first(where: { $0.isVisible && $0.canBecomeKey }) {
            panel.beginSheetModal(for: window) { response in
                completion(response == .OK ? panel.url : nil)
            }
        } else {
            panel.begin { response in
                completion(response == .OK ? panel.url : nil)
            }
        }
    }
}

// MARK: - Option Key Observer (Power-User Affordances)

@MainActor
final class ModifierKeyObserver: ObservableObject {
    @Published var isOptionPressed = false
    private var monitor: Any?

    init() {
        isOptionPressed = NSEvent.modifierFlags.contains(.option)
        monitor = NSEvent.addLocalMonitorForEvents(matching: .flagsChanged) { [weak self] event in
            let pressed = event.modifierFlags.contains(.option)
            Task { @MainActor [weak self] in
                if self?.isOptionPressed != pressed {
                    self?.isOptionPressed = pressed
                }
            }
            return event
        }
    }

    deinit {
        if let monitor {
            NSEvent.removeMonitor(monitor)
        }
    }
}
