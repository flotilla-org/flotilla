import Foundation

/// The install-command-line-tools step for Tender: `~/.local/bin/tender` as a
/// symlink into the signed bundle, so a terminal runs the same binary the agent
/// does and no copy can drift from it.
public struct CommandLineTool: Sendable {
    public enum Outcome: Equatable, Sendable {
        case linked(URL)
        case alreadyLinked(URL)
        /// A file that is not a symlink sits there, such as fleet-install's
        /// launcher. It is left alone and named, never overwritten.
        case refused(URL, String)
    }

    public var link: URL
    public var target: URL
    public var fileSystem: FileSystem

    public struct FileSystem: Sendable {
        /// The symlink's destination, nil when `link` is no symlink; throws when nothing is there.
        public var symlinkDestination: @Sendable (URL) throws -> String?
        public var createDirectory: @Sendable (URL) throws -> Void
        public var removeItem: @Sendable (URL) throws -> Void
        public var createSymlink: @Sendable (URL, String) throws -> Void

        public init(
            symlinkDestination: @escaping @Sendable (URL) throws -> String?,
            createDirectory: @escaping @Sendable (URL) throws -> Void,
            removeItem: @escaping @Sendable (URL) throws -> Void,
            createSymlink: @escaping @Sendable (URL, String) throws -> Void
        ) {
            self.symlinkDestination = symlinkDestination
            self.createDirectory = createDirectory
            self.removeItem = removeItem
            self.createSymlink = createSymlink
        }

        public static let live = FileSystem(
            symlinkDestination: { url in
                let path = url.path(percentEncoded: false)
                let attributes = try FileManager.default.attributesOfItem(atPath: path)
                guard attributes[.type] as? FileAttributeType == .typeSymbolicLink else { return nil }
                return try FileManager.default.destinationOfSymbolicLink(atPath: path)
            },
            createDirectory: { try FileManager.default.createDirectory(at: $0, withIntermediateDirectories: true) },
            removeItem: { try FileManager.default.removeItem(at: $0) },
            createSymlink: { try FileManager.default.createSymbolicLink(atPath: $0.path(percentEncoded: false), withDestinationPath: $1) }
        )
    }

    public init(link: URL, target: URL, fileSystem: FileSystem = .live) {
        self.link = link
        self.target = target
        self.fileSystem = fileSystem
    }

    public static func tender(home: URL, bundle: URL) -> CommandLineTool {
        CommandLineTool(
            link: home.appending(path: ".local/bin/tender"),
            target: bundle.appending(path: "Contents/MacOS/tender")
        )
    }

    public func install() throws -> Outcome {
        let destination = target.path(percentEncoded: false)
        let current: String?
        do {
            current = try fileSystem.symlinkDestination(link)
        } catch {
            // Nothing there yet.
            try fileSystem.createDirectory(link.deletingLastPathComponent())
            try fileSystem.createSymlink(link, destination)
            return .linked(link)
        }
        guard let current else {
            return .refused(link, "\(link.path(percentEncoded: false)) is a file, not a link; move it aside to link Tender's")
        }
        if current == destination {
            return .alreadyLinked(link)
        }
        // A link to another copy of tender (an older Tender.app, a build
        // directory) is ours to repoint.
        try fileSystem.removeItem(link)
        try fileSystem.createSymlink(link, destination)
        return .linked(link)
    }
}
