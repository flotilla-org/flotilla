import Foundation
import ServiceManagement

/// Registers portholed as its own launchd-managed LaunchAgent via
/// `SMAppService.agent`, using the bundled plist under
/// `Contents/Library/LaunchAgents/`. This keeps the daemon a separate launchd
/// job (dockerd model) so it — not the helper — vends the attach MachService
/// and owns its TCC grants. Mirrors `LoginItemRegistrar`.
///
/// Unchecked because `DaemonSupervisor` never runs two polls at once.
final class DaemonAgentRegistrar: @unchecked Sendable {
    /// Bundled plist file name; matches the file copied by the xtask bundler
    /// and the `Label` declared inside it.
    static let plistName = "work.flotilla.porthole.daemon.plist"
    static let label = "work.flotilla.porthole.daemon"

    enum ServiceStatus: Equatable {
        case notRegistered
        case enabled
        case requiresApproval
        case notFound
        case unknown
    }

    enum RegistrationResult: Equatable {
        case alreadyEnabled
        case registered
        case requiresApproval
        case failed(String)
    }

    struct Dependencies {
        var status: () -> ServiceStatus
        var register: () throws -> Void
        /// Returns once it is safe to register again.
        var unregister: () throws -> Void
        var job: () -> LaunchdJob
        var now: () -> ContinuousClock.Instant

        static func agent(plistName: String = DaemonAgentRegistrar.plistName) -> Self {
            let service = SMAppService.agent(plistName: plistName)
            return Self(
                status: { ServiceStatus(service.status) },
                register: { try service.register() },
                unregister: { try DaemonAgentRegistrar.unregisterAndWait(service) },
                job: { LaunchdJob.read(label: DaemonAgentRegistrar.label) },
                now: { ContinuousClock.now }
            )
        }
    }

    private let dependencies: Dependencies
    private var replaced: [ContinuousClock.Instant] = []

    /// Replacing once can fail: the record macOS kept still demands the old
    /// signature, and is dropped only when launchd tries again, some ten
    /// seconds later. The next replacement gets a record for this app.
    static let replaceInterval: Duration = .seconds(30)
    static let replaceLimit = 3

    init(dependencies: Dependencies = .agent()) {
        self.dependencies = dependencies
    }

    func currentStatus() -> ServiceStatus {
        dependencies.status()
    }

    func registerIfNeeded(daemonAnswers: Bool) -> RegistrationResult {
        switch dependencies.status() {
        case .enabled:
            guard !daemonAnswers, needsReplacing() else { return .alreadyEnabled }
            do {
                try dependencies.unregister()
            } catch {
                return .failed(String(describing: error))
            }
        case .requiresApproval:
            return .requiresApproval
        case .notRegistered, .notFound:
            break
        case .unknown:
            return .failed("unknown SMAppService status")
        }

        do {
            try dependencies.register()
            let nextStatus = dependencies.status()
            if nextStatus == .requiresApproval {
                return .requiresApproval
            }
            if nextStatus == .unknown {
                return .failed("unknown SMAppService status")
            }
            return .registered
        } catch {
            if dependencies.status() == .requiresApproval {
                return .requiresApproval
            }
            return .failed(String(describing: error))
        }
    }

    /// Whether an enabled service has to be registered afresh: after the app is
    /// replaced, `status` can stay enabled while launchd has lost the job or
    /// refuses to spawn it.
    private func needsReplacing() -> Bool {
        let now = dependencies.now()
        guard replaced.count < Self.replaceLimit,
              replaced.last.map({ now - $0 >= Self.replaceInterval }) ?? true
        else { return false }
        switch dependencies.job() {
        case .missing, .refused:
            replaced.append(now)
            return true
        case .loaded, .unknown:
            return false
        }
    }

    /// The synchronous `unregister()` returns before it is safe to register again.
    private static func unregisterAndWait(_ service: SMAppService) throws {
        let done = DispatchSemaphore(value: 0)
        nonisolated(unsafe) var failure: Error?
        service.unregister { error in
            failure = error
            done.signal()
        }
        done.wait()
        if let failure { throw failure }
    }
}

private extension DaemonAgentRegistrar.ServiceStatus {
    init(_ status: SMAppService.Status) {
        switch status {
        case .notRegistered:
            self = .notRegistered
        case .enabled:
            self = .enabled
        case .requiresApproval:
            self = .requiresApproval
        case .notFound:
            self = .notFound
        @unknown default:
            self = .unknown
        }
    }
}
