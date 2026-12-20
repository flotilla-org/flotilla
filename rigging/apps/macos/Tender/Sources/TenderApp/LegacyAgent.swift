import Darwin
import Foundation

/// fleet-install's own `work.flotilla.tender` launchd plist, from before
/// Tender.app. It carries the same label as the bundled agent, so the two
/// cannot both be loaded. Apple's advice for moving a LaunchAgent between
/// owners is that the old owner unregisters first, and only then the new one
/// registers (developer.apple.com/forums/thread/862994).
public struct LegacyAgent: Sendable {
    public var plist: URL
    public var exists: @Sendable (URL) -> Bool
    public var bootout: @Sendable (URL) throws -> Void
    public var remove: @Sendable (URL) throws -> Void

    public init(
        plist: URL,
        exists: @escaping @Sendable (URL) -> Bool,
        bootout: @escaping @Sendable (URL) throws -> Void,
        remove: @escaping @Sendable (URL) throws -> Void
    ) {
        self.plist = plist
        self.exists = exists
        self.bootout = bootout
        self.remove = remove
    }

    public static func live(home: URL = FileManager.default.homeDirectoryForCurrentUser) -> LegacyAgent {
        LegacyAgent(
            plist: home.appending(path: "Library/LaunchAgents/\(AgentService.label).plist"),
            exists: { FileManager.default.fileExists(atPath: $0.path(percentEncoded: false)) },
            bootout: LegacyAgent.launchctlBootout,
            remove: { try FileManager.default.removeItem(at: $0) }
        )
    }

    public var isPresent: Bool { exists(plist) }

    /// Stops and deletes the old job. A failed bootout still deletes the plist:
    /// a job that is not loaded fails bootout too, and the plist alone would
    /// load it again at the next login.
    public func retire() throws {
        try? bootout(plist)
        try remove(plist)
    }

    private static func launchctlBootout(_ plist: URL) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/launchctl")
        process.arguments = ["bootout", "gui/\(getuid())", plist.path(percentEncoded: false)]
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        process.waitUntilExit()
    }
}
