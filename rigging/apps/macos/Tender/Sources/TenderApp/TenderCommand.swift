import Foundation

/// What `Tender.app/Contents/MacOS/Tender` does: Wheelhouse and Porthole run it
/// to install Tender, and a person opening Tender.app from Finder gets `register`.
public enum TenderCommand: Equatable, Sendable {
    /// Register the agent. `adopt` first retires fleet-install's plist;
    /// `replace` unregisters and registers again, which SMAppService.h asks for
    /// after the bundle's plist or executable changed (an update in place).
    case register(adopt: Bool, replace: Bool)
    case unregister
    case status
    case installCommandLineTools

    public static let usage = """
        usage: Tender [register [--adopt] [--replace] | unregister | status | install-command-line-tools]
          register                     register Tender's LaunchAgent (the default)
            --adopt                    first retire fleet-install's work.flotilla.tender agent
            --replace                  unregister and register again, after an update
          unregister                   stop the agent and remove it from Login Items
          status                       print the agent's state
          install-command-line-tools   link ~/.local/bin/tender into this bundle
        """

    /// Finder passes `-psn_…` on older systems; anything else unknown is a usage error.
    public static func parse(_ arguments: [String]) -> TenderCommand? {
        let words = arguments.filter { !$0.hasPrefix("-psn_") }
        guard let verb = words.first else { return .register(adopt: false, replace: false) }
        let flags = Set(words.dropFirst())
        switch verb {
        case "register":
            guard flags.isSubset(of: ["--adopt", "--replace"]) else { return nil }
            return .register(adopt: flags.contains("--adopt"), replace: flags.contains("--replace"))
        case "unregister" where flags.isEmpty: return .unregister
        case "status" where flags.isEmpty: return .status
        case "install-command-line-tools" where flags.isEmpty: return .installCommandLineTools
        default: return nil
        }
    }
}

/// Exit codes, so a caller can tell waiting for the person from failing.
public enum TenderExit: Int32, Sendable {
    case ok = 0
    case failed = 1
    case awaitingApproval = 2
    /// fleet-install's agent holds the label; `register --adopt` takes it over.
    case legacyAgentPresent = 3
    case usage = 64
}

public struct TenderRunner: Sendable {
    public var agent: AgentService
    public var legacy: LegacyAgent
    public var tool: CommandLineTool
    public var print: @Sendable (String) -> Void

    public init(agent: AgentService, legacy: LegacyAgent, tool: CommandLineTool, print: @escaping @Sendable (String) -> Void) {
        self.agent = agent
        self.legacy = legacy
        self.tool = tool
        self.print = print
    }

    public func run(_ command: TenderCommand) async -> TenderExit {
        switch command {
        case let .register(adopt, replace): return await register(adopt: adopt, replace: replace)
        case .unregister: return await unregister()
        case .status: return status()
        case .installCommandLineTools: return installTool()
        }
    }

    private func register(adopt: Bool, replace: Bool) async -> TenderExit {
        if legacy.isPresent {
            guard adopt else {
                print("fleet-install's Tender agent is installed (\(legacy.plist.path(percentEncoded: false))); it holds the label \(AgentService.label).")
                print("Run `Tender register --adopt` to retire it and run Tender from this app instead.")
                return .legacyAgentPresent
            }
            do {
                try legacy.retire()
                print("retired \(legacy.plist.path(percentEncoded: false))")
            } catch {
                print("could not retire \(legacy.plist.path(percentEncoded: false)): \(error)")
                return .failed
            }
        }
        if replace, agent.status() != .notRegistered {
            do {
                try await agent.unregister()
            } catch {
                print("unregister before registering again failed: \(error)")
                return .failed
            }
        }
        switch agent.status() {
        case .enabled:
            print("Tender agent: \(AgentStatus.enabled.name)")
            return .ok
        case .requiresApproval:
            return awaitApproval()
        case .unknown:
            print("Tender agent: \(AgentStatus.unknown.name)")
            return .failed
        case .notRegistered, .notFound:
            break
        }
        do {
            try agent.register()
        } catch {
            // Registering an agent the person has not approved yet throws, and
            // leaves it waiting for approval: that is not a failure.
            if agent.status() == .requiresApproval { return awaitApproval() }
            print("register failed: \(error)")
            return .failed
        }
        switch agent.status() {
        case .enabled:
            print("Tender agent: \(AgentStatus.enabled.name)")
            return .ok
        case .requiresApproval:
            return awaitApproval()
        case let other:
            print("Tender agent after registering: \(other.name)")
            return .failed
        }
    }

    private func awaitApproval() -> TenderExit {
        print("Tender agent: \(AgentStatus.requiresApproval.name). Turn on Tender in System Settings > General > Login Items.")
        agent.openLoginItemsSettings()
        return .awaitingApproval
    }

    private func unregister() async -> TenderExit {
        guard agent.status() != .notRegistered else {
            print("Tender agent: \(AgentStatus.notRegistered.name)")
            return .ok
        }
        do {
            try await agent.unregister()
            print("Tender agent: \(agent.status().name)")
            return .ok
        } catch {
            print("unregister failed: \(error)")
            return .failed
        }
    }

    private func status() -> TenderExit {
        print("Tender agent: \(agent.status().name)")
        if legacy.isPresent {
            print("fleet-install's agent: \(legacy.plist.path(percentEncoded: false))")
        }
        return .ok
    }

    private func installTool() -> TenderExit {
        do {
            switch try tool.install() {
            case let .linked(link):
                print("linked \(link.path(percentEncoded: false)) -> \(tool.target.path(percentEncoded: false))")
                return .ok
            case let .alreadyLinked(link):
                print("\(link.path(percentEncoded: false)) already links here")
                return .ok
            case let .refused(_, reason):
                print(reason)
                return .failed
            }
        } catch {
            print("could not link \(tool.link.path(percentEncoded: false)): \(error)")
            return .failed
        }
    }
}
