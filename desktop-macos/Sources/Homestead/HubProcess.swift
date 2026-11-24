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
    private(set) var setupCode: String?

    var isRunning: Bool {
        process?.isRunning ?? false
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
        let proc = Process()
        proc.executableURL = binary
        proc.arguments = [
            "--db", Self.dbURL.path,
            "--listen", listen,
            "--origin", "http://localhost:8787",
        ]

        let stdoutPipe = Pipe()
        proc.standardOutput = stdoutPipe
        proc.standardError = Pipe()

        stdoutPipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            guard !data.isEmpty, let text = String(data: data, encoding: .utf8) else { return }
            for line in text.split(separator: "\n") {
                let s = String(line)
                if let range = s.range(of: "Setup code: ") {
                    let code = String(s[range.upperBound...]).trimmingCharacters(in: .whitespacesAndNewlines)
                    if !code.isEmpty {
                        self?.setupCode = code
                    }
                }
            }
        }

        try proc.run()
        self.process = proc
    }

    func stop() {
        setKeepAwake(false)
        if let proc = process, proc.isRunning {
            proc.terminate()
            proc.waitUntilExit()
        }
        process = nil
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
