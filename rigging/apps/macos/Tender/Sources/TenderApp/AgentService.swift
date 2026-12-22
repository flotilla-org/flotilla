import Foundation
import ServiceManagement

/// The `tender serve` LaunchAgent sealed into Tender.app, as SMAppService sees it.
public enum AgentStatus: Equatable, Sendable {
    case notRegistered
    case enabled
    case requiresApproval
    case notFound
    case unknown
}

public struct AgentService: Sendable {
    /// Bundled plist name; its `Label` is the same without `.plist`.
    public static let plistName = "work.flotilla.tender.plist"
    public static let label = "work.flotilla.tender"

    public var status: @Sendable () -> AgentStatus
    public var register: @Sendable () throws -> Void
    public var unregister: @Sendable () async throws -> Void
    public var openLoginItemsSettings: @Sendable () -> Void

    public init(
        status: @escaping @Sendable () -> AgentStatus,
        register: @escaping @Sendable () throws -> Void,
        unregister: @escaping @Sendable () async throws -> Void,
        openLoginItemsSettings: @escaping @Sendable () -> Void
    ) {
        self.status = status
        self.register = register
        self.unregister = unregister
        self.openLoginItemsSettings = openLoginItemsSettings
    }

    public static func live() -> AgentService {
        let plistName = AgentService.plistName
        return         AgentService(
            status: { AgentStatus(SMAppService.agent(plistName: plistName).status) },
            register: { try SMAppService.agent(plistName: plistName).register() },
            // The async form returns once launchd has stopped the job, which is
            // when SMAppService.h says registering again is safe.
            unregister: { try await SMAppService.agent(plistName: plistName).unregister() },
            openLoginItemsSettings: { SMAppService.openSystemSettingsLoginItems() }
        )
    }
}

extension AgentStatus {
    init(_ status: SMAppService.Status) {
        switch status {
        case .notRegistered: self = .notRegistered
        case .enabled: self = .enabled
        case .requiresApproval: self = .requiresApproval
        case .notFound: self = .notFound
        @unknown default: self = .unknown
        }
    }

    public var name: String {
        switch self {
        case .notRegistered: return "not registered"
        case .enabled: return "enabled"
        case .requiresApproval: return "waiting for approval in Login Items"
        // Before the first register() the system has never seen the agent, and
        // reports notFound rather than notRegistered
        // (developer.apple.com/forums/thread/719862).
        case .notFound: return "never registered"
        case .unknown: return "unknown"
        }
    }
}
