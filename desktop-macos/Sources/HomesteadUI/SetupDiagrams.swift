import SwiftUI

// MARK: - Animated Home Topology Diagram (Step 0: Welcome)

struct HomeTopologyDiagramView: View {
    let emblem: String
    let homesteadName: String
    let accent: HomesteadAccentPreset

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var focusedNode: TopologyNode = .home
    @State private var pulse = false

    enum TopologyNode: String, CaseIterable {
        case home = "Private at home"
        case phones = "Family phones"
        case door = "Optional front door"

        var icon: String {
            switch self {
            case .home: return "house.fill"
            case .phones: return "iphone"
            case .door: return "globe"
            }
        }

        var detail: String {
            switch self {
            case .home:
                return "Lives on this Mac — no cloud accounts or monthly subscriptions."
            case .phones:
                return "Scan one QR code on home Wi-Fi to open your apps from any phone, no passwords."
            case .door:
                return "Stay 100% on home Wi-Fi, or turn on an encrypted front door later when away."
            }
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ZStack {
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .fill(
                        LinearGradient(
                            colors: [accent.color.opacity(0.11), Color.primary.opacity(0.025)],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 14, style: .continuous)
                            .stroke(Color.primary.opacity(0.08), lineWidth: 1)
                    )

                // Dashed connection lines + pulsing Wi-Fi rings
                GeometryReader { geo in
                    let midY = geo.size.height * 0.42
                    let midX = geo.size.width * 0.50

                    Path { p in
                        p.move(to: CGPoint(x: geo.size.width * 0.24, y: midY))
                        p.addLine(to: CGPoint(x: midX - 28, y: midY))
                    }
                    .stroke(accent.color.opacity(0.55), style: StrokeStyle(lineWidth: 1.8, lineCap: .round, dash: [4, 4]))

                    Path { p in
                        p.move(to: CGPoint(x: midX + 28, y: midY))
                        p.addLine(to: CGPoint(x: geo.size.width * 0.78, y: midY))
                    }
                    .stroke(Color.secondary.opacity(0.35), style: StrokeStyle(lineWidth: 1.5, lineCap: .round, dash: [4, 4]))

                    if !reduceMotion {
                        Circle()
                            .stroke(accent.color.opacity(pulse ? 0.0 : 0.4), lineWidth: 1.6)
                            .frame(width: pulse ? 98 : 54, height: pulse ? 98 : 54)
                            .position(x: midX, y: midY)
                            .animation(.easeOut(duration: 2.2).repeatForever(autoreverses: false), value: pulse)
                    }
                }

                HStack(spacing: 0) {
                    // Left: Phones on Wi-Fi
                    Button {
                        focusedNode = .phones
                    } label: {
                        VStack(spacing: 5) {
                            ZStack {
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .fill(Color(nsColor: .controlBackgroundColor))
                                    .frame(width: 44, height: 44)
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                                            .stroke(focusedNode == .phones ? accent.color : Color.primary.opacity(0.1), lineWidth: focusedNode == .phones ? 1.8 : 1)
                                    )
                                Image(systemName: "iphone.gen3")
                                    .font(.system(size: 18, weight: .medium))
                                    .foregroundStyle(accent.color)
                            }
                            Text("Phones")
                                .font(.system(size: 10, weight: .semibold))
                                .foregroundStyle(.secondary)
                        }
                    }
                    .buttonStyle(.plain)
                    .frame(maxWidth: .infinity)

                    // Center: Homestead on this Mac
                    Button {
                        focusedNode = .home
                    } label: {
                        VStack(spacing: 5) {
                            ZStack {
                                RoundedRectangle(cornerRadius: 16, style: .continuous)
                                    .fill(
                                        LinearGradient(
                                            colors: [accent.lightColor, accent.color],
                                            startPoint: .topLeading,
                                            endPoint: .bottomTrailing
                                        )
                                    )
                                    .frame(width: 54, height: 54)
                                    .shadow(color: accent.color.opacity(0.28), radius: 8, y: 3)
                                Text(emblem)
                                    .font(.system(size: 24))
                            }
                            Text(homesteadName)
                                .font(.system(size: 10.5, weight: .semibold))
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .frame(maxWidth: 120)
                        }
                    }
                    .buttonStyle(.plain)
                    .frame(maxWidth: .infinity)

                    // Right: Optional Front Door
                    Button {
                        focusedNode = .door
                    } label: {
                        VStack(spacing: 5) {
                            ZStack {
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .fill(Color(nsColor: .controlBackgroundColor))
                                    .frame(width: 44, height: 44)
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                                            .stroke(
                                                focusedNode == .door ? accent.color : Color.primary.opacity(0.12),
                                                style: StrokeStyle(lineWidth: focusedNode == .door ? 1.8 : 1, dash: focusedNode == .door ? [] : [3, 3])
                                            )
                                    )
                                Image(systemName: "door.left.hand.closed")
                                    .font(.system(size: 17, weight: .medium))
                                    .foregroundStyle(focusedNode == .door ? accent.color : .secondary)
                            }
                            Text("Front door")
                                .font(.system(size: 10, weight: .semibold))
                                .foregroundStyle(.secondary)
                        }
                    }
                    .buttonStyle(.plain)
                    .frame(maxWidth: .infinity)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 12)
            }
            .frame(height: 112)
            .onAppear {
                pulse = true
            }

            // Interactive pill tabs + crisp 1-liner
            HStack(spacing: 6) {
                ForEach(TopologyNode.allCases, id: \.self) { node in
                    let active = focusedNode == node
                    Button {
                        withAnimation(.easeInOut(duration: 0.18)) {
                            focusedNode = node
                        }
                    } label: {
                        Label(node.rawValue, systemImage: node.icon)
                            .font(.system(size: 10.5, weight: .medium))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                            .background(active ? accent.color.opacity(0.14) : Color.primary.opacity(0.04))
                            .foregroundStyle(active ? accent.color : .secondary)
                            .clipShape(Capsule())
                            .overlay(
                                Capsule()
                                    .stroke(active ? accent.color.opacity(0.35) : Color.clear, lineWidth: 1)
                            )
                    }
                    .buttonStyle(.plain)
                }
            }

            Text(focusedNode.detail)
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

// MARK: - App Data-Mesh Diagram (Step 1: Starter Apps)

struct AppMeshDiagramView: View {
    let installedIDs: Set<String>
    let accent: HomesteadAccentPreset

    private var hasRecipes: Bool { installedIDs.contains(where: { $0.contains("recipe") }) }
    private var hasGrocery: Bool { installedIDs.contains(where: { $0.contains("grocery") }) }
    private var hasReceipts: Bool { installedIDs.contains(where: { $0.contains("receipt") }) }

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                Label("Apps that share one family brain", systemImage: "sparkles")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(accent.color)
                Text("Recipes can add ingredients straight to Grocery List, and receipts stay organized automatically.")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Spacer(minLength: 4)

            VStack(spacing: 6) {
                HStack(spacing: 5) {
                    meshPill("Recipes", active: hasRecipes)
                    meshPill("Grocery", active: hasGrocery)
                    meshPill("Receipts", active: hasReceipts)
                }

                HStack(spacing: 24) {
                    Rectangle().fill(accent.color.opacity(hasRecipes ? 0.9 : 0.3)).frame(width: 1.5, height: 8)
                    Rectangle().fill(accent.color.opacity(hasGrocery ? 0.9 : 0.3)).frame(width: 1.5, height: 8)
                    Rectangle().fill(accent.color.opacity(hasReceipts ? 0.9 : 0.3)).frame(width: 1.5, height: 8)
                }

                Text("One Private Family Vault")
                    .font(.system(size: 9.5, weight: .bold))
                    .foregroundStyle(accent.color)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 4)
                    .background(accent.color.opacity(0.13))
                    .clipShape(Capsule())
                    .overlay(Capsule().stroke(accent.color.opacity(0.35), lineWidth: 1))
            }
        }
        .padding(10)
        .background(accent.color.opacity(0.06))
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .stroke(accent.color.opacity(0.16), lineWidth: 1)
        )
    }

    private func meshPill(_ title: String, active: Bool) -> some View {
        Text(title)
            .font(.system(size: 9, weight: .semibold))
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(active ? accent.color : Color(nsColor: .controlBackgroundColor))
            .foregroundStyle(active ? .white : .primary)
            .clipShape(Capsule())
            .overlay(
                Capsule().stroke(active ? accent.color : Color.primary.opacity(0.12), lineWidth: 1)
            )
    }
}

// MARK: - Safety Net Diagram (Step 3: Backups & Recovery)

struct SafetyNetDiagramView: View {
    let folderLabel: String
    let keySaved: Bool
    let backupDone: Bool
    let accent: HomesteadAccentPreset

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var glide = false

    var body: some View {
        VStack(spacing: 10) {
            VStack(spacing: 8) {
                HStack(spacing: 8) {
                    // Left: Homestead
                    HStack(spacing: 6) {
                        Text("🏡").font(.system(size: 16))
                        VStack(alignment: .leading, spacing: 1) {
                            Text("Homestead")
                                .font(.caption2.weight(.semibold))
                            Text("Encrypted")
                                .font(.system(size: 9))
                                .foregroundStyle(.secondary)
                        }
                    }
                    .padding(.horizontal, 9)
                    .padding(.vertical, 7)
                    .background(Color(nsColor: .controlBackgroundColor))
                    .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 9, style: .continuous)
                            .stroke(Color.primary.opacity(0.1), lineWidth: 1)
                    )

                    // Center: Animated encrypted stream
                    VStack(spacing: 3) {
                        Text("Encrypted daily")
                            .font(.system(size: 9, weight: .semibold))
                            .foregroundStyle(accent.color)
                        ZStack(alignment: .leading) {
                            Capsule()
                                .fill(accent.color.opacity(0.2))
                                .frame(height: 3)
                            Image(systemName: "lock.fill")
                                .font(.system(size: 9, weight: .bold))
                                .foregroundStyle(.white)
                                .padding(4)
                                .background(accent.color)
                                .clipShape(Circle())
                                .offset(x: reduceMotion ? 34 : (glide ? 68 : 0))
                                .animation(.easeInOut(duration: 2.0).repeatForever(autoreverses: false), value: glide)
                        }
                        .frame(width: 86, height: 18)
                    }

                    // Right: Backup folder
                    HStack(spacing: 6) {
                        Image(systemName: backupDone ? "checkmark.circle.fill" : "icloud.fill")
                            .font(.system(size: 14))
                            .foregroundStyle(backupDone ? .green : accent.color)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(folderLabel)
                                .font(.caption2.weight(.semibold))
                                .lineLimit(1)
                            Text("Locked copies")
                                .font(.system(size: 9))
                                .foregroundStyle(.secondary)
                        }
                    }
                    .padding(.horizontal, 9)
                    .padding(.vertical, 7)
                    .background(backupDone ? Color.green.opacity(0.10) : Color(nsColor: .controlBackgroundColor))
                    .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 9, style: .continuous)
                            .stroke(backupDone ? Color.green.opacity(0.35) : Color.primary.opacity(0.1), lineWidth: 1)
                    )
                }

                // Bottom key callout
                HStack(spacing: 6) {
                    Image(systemName: "key.fill")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(keySaved ? .green : accent.color)
                    Text("Your Recovery Key unlocks your account and encrypted backups")
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(keySaved ? .green : .primary)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background((keySaved ? Color.green : accent.color).opacity(0.11))
                .clipShape(Capsule())
            }
            .frame(maxWidth: .infinity)
            .padding(10)
            .background(accent.color.opacity(0.05))
            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .stroke(Color.primary.opacity(0.08), lineWidth: 1)
            )
            .onAppear { glide = true }

            // Two concise 1-line pills
            HStack(alignment: .top, spacing: 8) {
                safetyPill(
                    icon: "key.horizontal.fill",
                    title: "Avoid getting locked out",
                    detail: "Lets you back in if you lose your devices."
                )
                safetyPill(
                    icon: "externaldrive.badge.checkmark",
                    title: "Daily encrypted backups",
                    detail: "Cloud folders only ever see locked files."
                )
            }
            .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func safetyPill(icon: String, title: String, detail: String) -> some View {
        HStack(alignment: .top, spacing: 6) {
            Image(systemName: icon)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(accent.color)
                .padding(.top, 1)
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(.system(size: 10.5, weight: .semibold))
                Text(detail)
                    .font(.system(size: 10))
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 7)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(Color.primary.opacity(0.035))
        .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
    }
}

// MARK: - Live Miniature Home Screen Preview (Persistent Right Rail)

struct LiveHomePreviewView: View {
    let homesteadName: String
    let emblem: String
    let accent: HomesteadAccentPreset
    let installedApps: [InstalledApp]
    let wishes: [String]
    let memberNames: [String]
    let phoneConnectedDevice: String?
    let backupReady: Bool

    var body: some View {
        VStack(spacing: 10) {
            HStack(spacing: 5) {
                Image(systemName: "iphone")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(accent.color)
                Text("LIVE HOME PREVIEW")
                    .font(.system(size: 10, weight: .bold))
                    .tracking(0.6)
                    .foregroundStyle(.secondary)
            }

            // Miniature phone bezel
            VStack(spacing: 0) {
                Capsule()
                    .fill(Color.primary.opacity(0.18))
                    .frame(width: 44, height: 4)
                    .padding(.top, 7)
                    .padding(.bottom, 7)

                VStack(spacing: 0) {
                    // Tinted Homestead header
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Label("Home Wi-Fi", systemImage: "wifi")
                                .font(.system(size: 9, weight: .medium))
                                .foregroundStyle(.white.opacity(0.85))
                            Spacer()
                            if backupReady {
                                Label("Backed up", systemImage: "checkmark.shield.fill")
                                    .font(.system(size: 8.5, weight: .semibold))
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(.white.opacity(0.2))
                                    .foregroundStyle(.white)
                                    .clipShape(Capsule())
                            } else {
                                Text("Private")
                                    .font(.system(size: 9, weight: .medium))
                                    .foregroundStyle(.white.opacity(0.8))
                            }
                        }

                        HStack(spacing: 9) {
                            Text(emblem)
                                .font(.system(size: 19))
                                .frame(width: 34, height: 34)
                                .background(.white.opacity(0.2))
                                .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
                                .id(emblem)
                                .transition(.scale.combined(with: .opacity))

                            VStack(alignment: .leading, spacing: 1) {
                                Text(homesteadName)
                                    .font(.system(size: 12, weight: .semibold))
                                    .foregroundStyle(.white)
                                    .lineLimit(1)
                                Text(installedApps.isEmpty ? "Ready for your apps" : "\(installedApps.count) \(installedApps.count == 1 ? "app" : "apps") ready")
                                    .font(.system(size: 9.5))
                                    .foregroundStyle(.white.opacity(0.82))
                            }
                        }
                    }
                    .padding(11)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        LinearGradient(
                            colors: [accent.lightColor, accent.color],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                    )
                    .animation(.easeInOut(duration: 0.25), value: accent.hex)

                    // App icon grid
                    VStack(spacing: 10) {
                        let columns = Array(repeating: GridItem(.flexible(), spacing: 8), count: 3)
                        LazyVGrid(columns: columns, spacing: 10) {
                            ForEach(installedApps.prefix(6)) { app in
                                VStack(spacing: 3) {
                                    AppIconBadge(appID: app.id, displayName: app.displayName, size: 34)
                                    Text(app.displayName)
                                        .font(.system(size: 9, weight: .medium))
                                        .lineLimit(1)
                                        .minimumScaleFactor(0.82)
                                }
                                .transition(.scale(scale: 0.6).combined(with: .opacity))
                            }

                            ForEach(wishes.prefix(2), id: \.self) { wish in
                                VStack(spacing: 3) {
                                    ZStack {
                                        RoundedRectangle(cornerRadius: 9, style: .continuous)
                                            .fill(accent.color.opacity(0.12))
                                            .frame(width: 34, height: 34)
                                            .overlay(
                                                RoundedRectangle(cornerRadius: 9, style: .continuous)
                                                    .stroke(accent.color.opacity(0.45), style: StrokeStyle(lineWidth: 1, dash: [3, 2]))
                                            )
                                        Image(systemName: "sparkles")
                                            .font(.system(size: 14, weight: .semibold))
                                            .foregroundStyle(accent.color)
                                    }
                                    Text(wish)
                                        .font(.system(size: 8.5, weight: .medium))
                                        .foregroundStyle(accent.color)
                                        .lineLimit(1)
                                }
                                .transition(.scale(scale: 0.7).combined(with: .opacity))
                            }

                            let used = min(installedApps.count, 6) + min(wishes.count, 2)
                            let placeholders = max(0, 6 - used)
                            ForEach(0..<placeholders, id: \.self) { _ in
                                VStack(spacing: 3) {
                                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                                        .fill(Color.primary.opacity(0.04))
                                        .frame(width: 34, height: 34)
                                        .overlay(
                                            RoundedRectangle(cornerRadius: 9, style: .continuous)
                                                .stroke(Color.primary.opacity(0.08), style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
                                        )
                                    Capsule()
                                        .fill(Color.primary.opacity(0.07))
                                        .frame(width: 28, height: 5)
                                }
                            }
                        }
                        .animation(.spring(response: 0.34, dampingFraction: 0.78), value: installedApps.count)
                        .animation(.spring(response: 0.34, dampingFraction: 0.78), value: wishes.count)

                        // Household status box
                        VStack(alignment: .leading, spacing: 6) {
                            HStack {
                                Text("HOUSEHOLD")
                                    .font(.system(size: 8.5, weight: .bold))
                                    .foregroundStyle(.secondary)
                                Spacer()
                                if phoneConnectedDevice != nil {
                                    Label("Live", systemImage: "checkmark.circle.fill")
                                        .font(.system(size: 8.5, weight: .semibold))
                                        .foregroundStyle(.green)
                                }
                            }

                            if memberNames.isEmpty {
                                Text("Your name appears here")
                                    .font(.system(size: 9.5))
                                    .foregroundStyle(.secondary)
                            } else {
                                HStack(spacing: 4) {
                                    ForEach(memberNames.prefix(3), id: \.self) { name in
                                        HStack(spacing: 4) {
                                            Circle()
                                                .fill(phoneConnectedDevice != nil ? Color.green : accent.color)
                                                .frame(width: 5, height: 5)
                                            Text(name)
                                                .font(.system(size: 9.5, weight: .medium))
                                                .lineLimit(1)
                                        }
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 3)
                                        .background(Color.primary.opacity(0.05))
                                        .clipShape(Capsule())
                                    }
                                }
                            }

                            if let device = phoneConnectedDevice {
                                Text("\(device) connected")
                                    .font(.system(size: 9, weight: .medium))
                                    .foregroundStyle(.green)
                                    .lineLimit(1)
                            }
                        }
                        .padding(8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color(nsColor: .controlBackgroundColor))
                        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .stroke(Color.primary.opacity(0.07), lineWidth: 1)
                        )
                    }
                    .padding(11)
                    .background(Color(nsColor: .windowBackgroundColor))
                }
                .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 18, style: .continuous)
                        .stroke(Color.primary.opacity(0.09), lineWidth: 1)
                )
            }
            .padding(7)
            .frame(width: 212)
            .background(Color(nsColor: .controlBackgroundColor))
            .clipShape(RoundedRectangle(cornerRadius: 26, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 26, style: .continuous)
                    .stroke(Color.primary.opacity(0.14), lineWidth: 3)
            )
            .shadow(color: accent.color.opacity(0.12), radius: 14, y: 6)

            Text("Updates live as you set up")
                .font(.caption2)
                .foregroundStyle(.secondary)
        }
        .padding(16)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(
            LinearGradient(
                colors: [accent.color.opacity(0.10), accent.color.opacity(0.03)],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
        )
    }
}
