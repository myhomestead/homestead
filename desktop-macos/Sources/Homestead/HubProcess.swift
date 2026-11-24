import Foundation
import ServiceManagement

/// Manages the bundled `homestead-hub` child process, keep-awake (`caffeinate`),
/// and Launch at Login (`SMAppService`).
final class HubProcess {
    static let dataDirectory: URL = {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
        return base.appendingPathComponent("dev.myhomestead.homestead2", isDirectory: true)
    }()

    static var dbURL: URL { dataDirectory.appendingPathComponent("homestead.db") }
    static var localKeyURL: URL { dataDirectory.appendingPathComponent("homestead.db.local-key") }

    private var process: Process?
    private var caffeinateProcess: Process?
    private var stdoutPipe: Pipe?
    private var stderrPipe: Pipe?
    private var isStoppingIntentionally = false

    private let logLock = NSLock()
    private var logLines: [String] = []
    private let maxLogLines = 500

    private(set) var setupCode: String?
    var onLogLine: ((String) -> Void)?
    var onUnexpectedExit: ((Int32) -> Void)?

    var isRunning: Bool {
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

    var localKey: String? {
        guard let raw = try? String(contentsOf: Self.localKeyURL, encoding: .utf8) else {
            return nil
        }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    var consoleURL: URL {
        if let key = localKey {
            if let code = setupCode {
                return URL(string: "http://localhost:8787/#setup=\(code)&local=\(key)")!
            }
            return URL(string: "http://localhost:8787/#local=\(key)")!
        }
        return URL(string: "http://localhost:8787/")!
    }

    func start() throws {
        try FileManager.default.createDirectory(at: Self.dataDirectory, withIntermediateDirectories: true)

        guard let binary = Self.locateHubBinary() else {
            throw HubAPIError.server(
                status: 0,
                message: "Could not find the homestead-hub binary. Run `cargo build -p homestead-hub` or `./build-app.sh` first."
            )
        }

        // Try LAN-accessible 0.0.0.0:8787 first; fall back to loopback if blocked.
        do {
            try launch(binary: binary, listen: "0.0.0.0:8787")
        } catch {
            try launch(binary: binary, listen: "127.0.0.1:8787")
        }
    }

    private func launch(binary: URL, listen: String) throws {
        isStoppingIntentionally = false
        let proc = Process()
        proc.executableURL = binary
        proc.arguments = [
            "--db", Self.dbURL.path,
            "--listen", listen,
            "--origin", "http://localhost:8787",
        ]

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

    static func locateHubBinary() -> URL? {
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

        // 3. Repo checkout dev paths (when running via `swift run` or Xcode)
        var dir = URL(fileURLWithPath: fm.currentDirectoryPath)
        for _ in 0..<5 {
            for profile in ["release", "debug"] {
                let candidate = dir
                    .appendingPathComponent("target")
                    .appendingPathComponent(profile)
                    .appendingPathComponent("homestead-hub")
                if fm.isExecutableFile(atPath: candidate.path) {
                    return candidate
                }
            }
            dir.deleteLastPathComponent()
        }

        return nil
    }
}
