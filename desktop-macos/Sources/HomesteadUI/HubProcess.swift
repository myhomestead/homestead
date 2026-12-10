import Foundation
import ServiceManagement

/// Manages the bundled `homestead-hub` child process, keep-awake (`caffeinate`),
/// and Launch at Login (`SMAppService`).
public final class HubProcess {
    public static func resolvePort(environment: [String: String] = ProcessInfo.processInfo.environment) -> UInt16 {
        if let raw = environment["HOMESTEAD_PORT"]?.trimmingCharacters(in: .whitespacesAndNewlines),
           let parsed = UInt16(raw), parsed > 0 {
            return parsed
        }
        return 8787
    }

    public static func resolveDataDirectory(environment: [String: String] = ProcessInfo.processInfo.environment) -> URL {
        if let raw = environment["HOMESTEAD_DATA_DIR"]?.trimmingCharacters(in: .whitespacesAndNewlines),
           !raw.isEmpty {
            let expanded = (raw as NSString).expandingTildeInPath
            return URL(fileURLWithPath: expanded, isDirectory: true)
        }
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
        return base.appendingPathComponent("dev.myhomestead.homestead2", isDirectory: true)
    }

    public static var port: UInt16 { resolvePort() }
    public static var baseURL: URL { URL(string: "http://127.0.0.1:\(port)")! }
    public static var localOrigin: String { "http://localhost:\(port)" }

    public static var dataDirectory: URL { resolveDataDirectory() }

    public static var dbURL: URL { dataDirectory.appendingPathComponent("homestead.db") }
    public static var localKeyURL: URL { dataDirectory.appendingPathComponent("homestead.db.local-key") }

    public let dataDir: URL
    public let listenPort: UInt16
    public var dbFileURL: URL { dataDir.appendingPathComponent("homestead.db") }
    public var localKeyFileURL: URL { dataDir.appendingPathComponent("homestead.db.local-key") }

    private var process: Process?
    private var caffeinateProcess: Process?
    private var stdoutPipe: Pipe?
    private var stderrPipe: Pipe?
    private var isStoppingIntentionally = false

    private let logLock = NSLock()
    private var logLines: [String] = []
    private let maxLogLines = 500

    public private(set) var setupCode: String?
    public var onLogLine: ((String) -> Void)?
    public var onUnexpectedExit: ((Int32) -> Void)?

    public init(dataDir: URL = HubProcess.dataDirectory, port: UInt16 = HubProcess.port) {
        self.dataDir = dataDir
        self.listenPort = port
    }

    public var isRunning: Bool {
        process?.isRunning ?? false
    }

    func recentLogs() -> [String] {
        logLock.lock()
        defer { logLock.unlock() }
        return logLines
    }

    private func appendLogLine(_ line: String) {
        let timestamp = Self.logTimeFormatter.string(from: Date())
        let formatted = "[\(timestamp)] \(line)"
        logLock.lock()
        logLines.append(formatted)
        if logLines.count > maxLogLines {
            logLines.removeFirst(logLines.count - maxLogLines)
        }
        logLock.unlock()
        onLogLine?(formatted)
    }

    private static let logTimeFormatter: DateFormatter = {
        let f = DateFormatter()
        f.dateFormat = "HH:mm:ss"
        return f
    }()

    static func dataDirectorySizeString() -> String? {
        let fm = FileManager.default
        guard let enumerator = fm.enumerator(
            at: dataDirectory,
            includingPropertiesForKeys: [.fileSizeKey],
            options: [.skipsHiddenFiles]
        ) else { return nil }

        var total: UInt64 = 0
        for case let url as URL in enumerator {
            if let values = try? url.resourceValues(forKeys: [.fileSizeKey]),
               let size = values.fileSize {
                total += UInt64(max(0, size))
            }
        }
        return ByteCountFormatter.string(fromByteCount: Int64(total), countStyle: .file)
    }

    public var localKey: String? {
        guard let raw = try? String(contentsOf: localKeyFileURL, encoding: .utf8) else {
            return nil
        }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    public var consoleURL: URL {
        consoleURL(route: nil)
    }

    public func consoleURL(route: String?) -> URL {
        let origin = "http://localhost:\(listenPort)"
        var parts: [String] = []
        if let code = setupCode, !code.isEmpty {
            parts.append("setup=\(code)")
        }
        if let key = localKey, !key.isEmpty {
            parts.append("local=\(key)")
        }
        if let route, route.hasPrefix("/") {
            if let encoded = route.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) {
                parts.append("route=\(encoded)")
            }
        }
        if parts.isEmpty {
            if let route, route.hasPrefix("/") {
                return URL(string: "\(origin)/#\(route)")!
            }
            return URL(string: "\(origin)/")!
        }
        return URL(string: "\(origin)/#\(parts.joined(separator: "&"))")!
    }

    public func setupURL(step: SetupStep, restore: Bool = false) -> URL {
        let origin = "http://localhost:\(listenPort)"
        var parts: [String] = []
        if let code = setupCode, !code.isEmpty {
            parts.append("setup=\(code)")
        }
        if let key = localKey, !key.isEmpty {
            parts.append("local=\(key)")
        }
        if restore {
            parts.append("restore=1")
        } else if step != .welcome {
            parts.append("step=\(step.webQueryName)")
        }
        if parts.isEmpty {
            return URL(string: "\(origin)/")!
        }
        return URL(string: "\(origin)/#\(parts.joined(separator: "&"))")!
    }

    public func start() throws {
        try FileManager.default.createDirectory(at: dataDir, withIntermediateDirectories: true)

        guard let binary = Self.locateHubBinary() else {
            throw HubAPIError.server(
                status: 0,
                message: "Could not find the homestead-hub binary. Run `cargo build -p homestead-hub` or `./desktop-macos/dev.sh` first."
            )
        }

        // Try LAN-accessible 0.0.0.0:<port> first; fall back to loopback if blocked.
        do {
            try launch(binary: binary, listen: "0.0.0.0:\(listenPort)")
        } catch {
            try launch(binary: binary, listen: "127.0.0.1:\(listenPort)")
        }
    }

    private func launch(binary: URL, listen: String) throws {
        isStoppingIntentionally = false
        let proc = Process()
        proc.executableURL = binary
        var args = [
            "--db", dbFileURL.path,
            "--listen", listen,
            "--origin", "http://localhost:\(listenPort)",
        ]
        let env = ProcessInfo.processInfo.environment
        if let customAppsDir = env["HOMESTEAD_APPS_DIR"]?.trimmingCharacters(in: .whitespacesAndNewlines),
           !customAppsDir.isEmpty {
            args.append(contentsOf: ["--apps-dir", (customAppsDir as NSString).expandingTildeInPath])
        } else if let rawDataDir = env["HOMESTEAD_DATA_DIR"]?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !rawDataDir.isEmpty {
            // Keep isolated/dev launches separate from the user's real ~/Homestead Apps folder.
            args.append(contentsOf: ["--apps-dir", dataDir.appendingPathComponent("apps", isDirectory: true).path])
        }
        proc.arguments = args
        // macOS Finder-launched apps inherit a minimal PATH without Homebrew or
        // Tailscale CLI paths. Augment PATH so `cloudflared`, `tailscale`,
        // `pdftoppm`, and `tesseract` are discoverable out of the box.
        var childEnv = env
        let extraPaths = [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/Applications/Tailscale.app/Contents/MacOS",
        ]
        let existingPath = childEnv["PATH"] ?? "/usr/bin:/bin:/usr/sbin:/sbin"
        let parts = existingPath.split(separator: ":").map(String.init)
        let mergedPath = (parts + extraPaths.filter { !parts.contains($0) }).joined(separator: ":")
        childEnv["PATH"] = mergedPath
        proc.environment = childEnv

        let outPipe = Pipe()
        let errPipe = Pipe()
        proc.standardOutput = outPipe
        proc.standardError = errPipe
        self.stdoutPipe = outPipe
        self.stderrPipe = errPipe

        outPipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            if data.isEmpty {
                handle.readabilityHandler = nil
                return
            }
            guard let text = String(data: data, encoding: .utf8) else { return }
            for line in text.split(separator: "\n", omittingEmptySubsequences: true) {
                let s = String(line)
                if let range = s.range(of: "Setup code: ") {
                    let code = String(s[range.upperBound...]).trimmingCharacters(in: .whitespacesAndNewlines)
                    if !code.isEmpty {
                        self?.setupCode = code
                    }
                    // Avoid echoing the one-time setup code into the visible log viewer.
                    self?.appendLogLine("Setup code generated (ready for initial setup).")
                } else {
                    self?.appendLogLine(s)
                }
            }
        }

        errPipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            if data.isEmpty {
                handle.readabilityHandler = nil
                return
            }
            guard let text = String(data: data, encoding: .utf8) else { return }
            for line in text.split(separator: "\n", omittingEmptySubsequences: true) {
                self?.appendLogLine(String(line))
            }
        }

        proc.terminationHandler = { [weak self] terminated in
            guard let self else { return }
            self.stdoutPipe?.fileHandleForReading.readabilityHandler = nil
            self.stderrPipe?.fileHandleForReading.readabilityHandler = nil
            let status = terminated.terminationStatus
            self.appendLogLine("homestead-hub exited with status \(status).")
            if !self.isStoppingIntentionally {
                self.onUnexpectedExit?(status)
            }
        }

        try proc.run()
        self.process = proc
        appendLogLine("Started homestead-hub on \(listen).")
    }

    func stop() {
        isStoppingIntentionally = true
        setKeepAwake(false)
        stdoutPipe?.fileHandleForReading.readabilityHandler = nil
        stderrPipe?.fileHandleForReading.readabilityHandler = nil
        if let proc = process, proc.isRunning {
            proc.terminate()
            proc.waitUntilExit()
        }
        process = nil
        stdoutPipe = nil
        stderrPipe = nil
    }

    func setKeepAwake(_ enabled: Bool) {
        if enabled {
            guard caffeinateProcess == nil || caffeinateProcess?.isRunning == false else { return }
            let proc = Process()
            proc.executableURL = URL(fileURLWithPath: "/usr/bin/caffeinate")
            proc.arguments = ["-s", "-w", String(ProcessInfo.processInfo.processIdentifier)]
            try? proc.run()
            caffeinateProcess = proc
        } else {
            if let proc = caffeinateProcess, proc.isRunning {
                proc.terminate()
            }
            caffeinateProcess = nil
        }
    }

    // MARK: - Launch at Login

    static var launchAtLoginEnabled: Bool {
        SMAppService.mainApp.status == .enabled
    }

    static func setLaunchAtLogin(_ enabled: Bool) throws {
        if enabled {
            try SMAppService.mainApp.register()
        } else {
            try SMAppService.mainApp.unregister()
        }
    }

    // MARK: - Binary lookup

    public static func locateHubBinary() -> URL? {
        let fm = FileManager.default

        if let env = ProcessInfo.processInfo.environment["HOMESTEAD_HUB_BIN"],
           fm.isExecutableFile(atPath: env) {
            return URL(fileURLWithPath: env)
        }

        // 1. Inside Homestead.app/Contents/Helpers/homestead-hub
        let helper = Bundle.main.bundleURL
            .appendingPathComponent("Contents/Helpers/homestead-hub")
        if fm.isExecutableFile(atPath: helper.path) {
            return helper
        }

        // 2. Adjacent to the executable
        if let execDir = Bundle.main.executableURL?.deletingLastPathComponent() {
            let sibling = execDir.appendingPathComponent("homestead-hub")
            if fm.isExecutableFile(atPath: sibling.path) {
                return sibling
            }
        }

        // 3. Repo checkout dev paths (works from both `swift run` and Xcode DerivedData via #filePath).
        //    When both debug and release binaries exist, prefer the most recently built one (debug on tie)
        //    so a stale release build never shadows fresh debug changes.
        let searchRoots = [
            URL(fileURLWithPath: fm.currentDirectoryPath),
            URL(fileURLWithPath: #filePath).deletingLastPathComponent(),
        ]
        for startDir in searchRoots {
            var dir = startDir
            for _ in 0..<6 {
                let candidates = ["debug", "release"].compactMap { profile -> URL? in
                    let candidate = dir
                        .appendingPathComponent("target")
                        .appendingPathComponent(profile)
                        .appendingPathComponent("homestead-hub")
                    return fm.isExecutableFile(atPath: candidate.path) ? candidate : nil
                }
                if let best = newestExecutable(among: candidates) {
                    return best
                }
                let parent = dir.deletingLastPathComponent()
                if parent.path == dir.path { break }
                dir = parent
            }
        }

        return nil
    }

    private static func newestExecutable(among urls: [URL]) -> URL? {
        guard !urls.isEmpty else { return nil }
        return urls.max { lhs, rhs in
            let lDate = (try? lhs.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
            let rDate = (try? rhs.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
            // Strictly less-than preserves array order on ties (debug comes first).
            return lDate < rDate
        }
    }
}
