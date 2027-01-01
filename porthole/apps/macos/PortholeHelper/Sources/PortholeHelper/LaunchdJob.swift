import Foundation

/// What launchd holds for a service label, which can differ from what
/// `SMAppService.status` says (flotilla-org/porthole#217).
enum LaunchdJob: Equatable {
    case missing
    /// launchd refuses to spawn it: its record no longer fits the installed app.
    case refused
    case loaded
    /// launchctl could not be asked.
    case unknown

    /// `launchctl print`'s status when there is no such service.
    private static let noSuchService: Int32 = 113

    init(printStatus: Int32, output: String) {
        switch printStatus {
        case 0:
            // EX_CONFIG; a job that has started since shows as running.
            let refused = output.contains("last exit code = 78") && !output.contains("state = running")
            self = refused ? .refused : .loaded
        case Self.noSuchService:
            self = .missing
        default:
            self = .unknown
        }
    }

    static func read(label: String) -> Self {
        let process = Process()
        let output = Pipe()
        process.executableURL = URL(fileURLWithPath: "/bin/launchctl")
        process.arguments = ["print", "gui/\(getuid())/\(label)"]
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        do {
            try process.run()
        } catch {
            NSLog("failed to ask launchd about \(label): \(error)")
            return .unknown
        }
        let text = String(decoding: output.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
        process.waitUntilExit()
        return Self(printStatus: process.terminationStatus, output: text)
    }
}
