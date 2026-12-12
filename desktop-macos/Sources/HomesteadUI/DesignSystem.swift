import AppKit
import SwiftUI

// MARK: - Brand Emblem

public struct HomesteadEmblem: View {
    public let size: CGFloat

    public init(size: CGFloat = 44) {
        self.size = size
    }

    public var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
                .fill(
                    LinearGradient(
                        colors: [
                            Color(red: 0.25, green: 0.56, blue: 0.42),
                            Color(red: 0.16, green: 0.39, blue: 0.30),
                        ],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                )
            Image(systemName: "house.fill")
                .font(.system(size: size * 0.48, weight: .semibold))
                .foregroundStyle(.white)
        }
        .frame(width: size, height: size)
        .shadow(color: .black.opacity(0.14), radius: 4, y: 2)
    }
}

// MARK: - Haptics

public enum Haptics {
    public static func tap(_ pattern: NSHapticFeedbackManager.FeedbackPattern = .generic) {
        NSHapticFeedbackManager.defaultPerformer.perform(pattern, performanceTime: .default)
    }
}

// MARK: - Option Key Observer (for diagnostics menu rows)

@MainActor
public final class ModifierKeyObserver: ObservableObject {
    @Published public var isOptionPressed = NSEvent.modifierFlags.contains(.option)
    private var monitor: Any?

    public init() {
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

// MARK: - Native Menu Row Buttons

public struct MenuRowButton: View {
    public let title: String
    public let systemImage: String
    public var shortcutLabel: String?
    public var keyEquivalent: KeyEquivalent?
    public var isDisabled: Bool
    public let action: () -> Void

    @State private var isHovered = false

    public init(
        title: String,
        systemImage: String,
        shortcutLabel: String? = nil,
        keyEquivalent: KeyEquivalent? = nil,
        isDisabled: Bool = false,
        action: @escaping () -> Void
    ) {
        self.title = title
        self.systemImage = systemImage
        self.shortcutLabel = shortcutLabel
        self.keyEquivalent = keyEquivalent
        self.isDisabled = isDisabled
        self.action = action
    }

    public var body: some View {
        let btn = Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: systemImage)
                    .font(.system(size: 13))
                    .foregroundStyle(isDisabled ? Color.secondary.opacity(0.5) : Color.secondary)
                    .frame(width: 16, alignment: .center)
                Text(title)
                    .font(.callout)
                    .foregroundStyle(isDisabled ? Color.secondary : Color.primary)
                Spacer(minLength: 8)
                if let shortcutLabel {
                    Text(shortcutLabel)
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .contentShape(Rectangle())
            .background(
                RoundedRectangle(cornerRadius: 6, style: .continuous)
                    .fill(isHovered && !isDisabled ? Color.primary.opacity(0.08) : Color.clear)
            )
            .padding(.horizontal, 4)
        }
        .buttonStyle(.plain)
        .disabled(isDisabled)
        .onHover { isHovered = $0 }

        if let keyEquivalent {
            btn.keyboardShortcut(keyEquivalent, modifiers: .command)
        } else {
            btn
        }
    }
}

// MARK: - Open Panel Helper

public enum OpenPanelHelper {
    @MainActor
    public static func chooseBackupItem(completion: @escaping (URL?) -> Void) {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = "Choose Backup"
        panel.message = "Select your Homestead Backups folder or a .hsbackup file."
        let response = panel.runModal()
        completion(response == .OK ? panel.url : nil)
    }
}
