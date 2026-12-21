import Foundation

/// The install-command-line-tools step for Tender: `~/.local/bin/tender` as a
/// symlink into the signed bundle, so a terminal runs the same binary the agent
/// does and no copy can drift from it.
public struct CommandLineTool: Sendable {
    public enum Outcome: Equatable, Sendable {
        case linked
        case alreadyLinked
        /// A file that is not a symlink sits there, such as fleet-install's
        /// launcher. It is left alone and named, never overwritten.
        case refused(String)
    }

    public var link: URL
    public var target: URL

    public init(link: URL, target: URL) {
        self.link = link
        self.target = target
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
            current = try symlinkDestination()
        } catch {
            // Nothing there yet.
            try files.createDirectory(at: link.deletingLastPathComponent(), withIntermediateDirectories: true)
            try files.createSymbolicLink(atPath: linkPath, withDestinationPath: destination)
            return .linked
        }
        guard let current else {
            return .refused("\(link.path(percentEncoded: false)) is a file, not a link; move it aside to link Tender's")
        }
        if current == destination {
            return .alreadyLinked
        }
        // A link to another copy of tender (an older Tender.app, a build
        // directory) is ours to repoint.
        try files.removeItem(at: link)
        try files.createSymbolicLink(atPath: linkPath, withDestinationPath: destination)
        return .linked
    }

    private var files: FileManager { .default }
    private var linkPath: String { link.path(percentEncoded: false) }

    /// The link's destination, nil when a file that is no symlink is there;
    /// throws when nothing is there.
    private func symlinkDestination() throws -> String? {
        let attributes = try files.attributesOfItem(atPath: linkPath)
        guard attributes[.type] as? FileAttributeType == .typeSymbolicLink else { return nil }
        return try files.destinationOfSymbolicLink(atPath: linkPath)
    }
}
