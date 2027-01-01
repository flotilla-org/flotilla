import XCTest
@testable import PortholeHelper

final class DaemonAgentRegistrarTests: XCTestCase {
    private final class CallCounter: @unchecked Sendable {
        private let lock = NSLock()
        private var count = 0

        func increment() {
            lock.lock()
            defer { lock.unlock() }
            count += 1
        }

        func snapshot() -> Int {
            lock.lock()
            defer { lock.unlock() }
            return count
        }
    }

    private func makeRegistrar(
        status: @escaping () -> DaemonAgentRegistrar.ServiceStatus,
        register: @escaping () throws -> Void,
        unregister: @escaping () throws -> Void = { XCTFail("unregistered") },
        job: @escaping () -> LaunchdJob = { .loaded },
        now: @escaping () -> ContinuousClock.Instant = { ContinuousClock.now }
    ) -> DaemonAgentRegistrar {
        DaemonAgentRegistrar(dependencies: .init(status: status, register: register, unregister: unregister, job: job, now: now))
    }

    func testEnabledServiceLaunchdLostOrRefusesIsReplacedAtIntervalsAndThenLeft() {
        for job in [LaunchdJob.missing, .refused] {
            var enabled = true
            var calls: [String] = []
            var now = ContinuousClock.now
            let registrar = makeRegistrar(
                status: { enabled ? .enabled : .notRegistered },
                register: {
                    calls.append("register")
                    enabled = true
                },
                unregister: {
                    calls.append("unregister")
                    enabled = false
                },
                job: { job },
                now: { now }
            )

            for _ in 0..<DaemonAgentRegistrar.replaceLimit {
                calls = []
                XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .registered)
                XCTAssertEqual(calls, ["unregister", "register"])
                now += DaemonAgentRegistrar.replaceInterval - .seconds(1)
                XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .alreadyEnabled)
                now += .seconds(1)
            }
            XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .alreadyEnabled)
            XCTAssertEqual(calls, ["unregister", "register"])
        }
    }

    func testLaunchdIsNotAskedWhileTheDaemonAnswers() {
        let registrar = makeRegistrar(
            status: { .enabled },
            register: { XCTFail("registered") },
            job: {
                XCTFail("asked")
                return .missing
            }
        )

        XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: true), .alreadyEnabled)
    }

    func testEnabledServiceIsLeftAloneWhenLaunchdCannotBeAsked() {
        let registrar = makeRegistrar(status: { .enabled }, register: { XCTFail("registered") }, job: { .unknown })

        XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .alreadyEnabled)
    }

    func testFailureToUnregisterIsReported() {
        struct UnregisterError: Error, CustomStringConvertible {
            var description: String { "not permitted" }
        }
        let registrar = makeRegistrar(
            status: { .enabled },
            register: { XCTFail("registered") },
            unregister: { throw UnregisterError() },
            job: { .missing }
        )

        XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .failed("not permitted"))
    }

    func testEnabledServiceDoesNotRegisterAgain() {
        let calls = CallCounter()
        let registrar = makeRegistrar(
            status: { .enabled },
            register: { calls.increment() }
        )

        XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .alreadyEnabled)
        XCTAssertEqual(calls.snapshot(), 0)
    }

    func testRequiresApprovalDoesNotRegisterAgain() {
        let calls = CallCounter()
        let registrar = makeRegistrar(
            status: { .requiresApproval },
            register: { calls.increment() }
        )

        XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .requiresApproval)
        XCTAssertEqual(calls.snapshot(), 0)
    }

    func testNotRegisteredServiceRegisters() {
        var statuses: [DaemonAgentRegistrar.ServiceStatus] = [.notRegistered, .enabled]
        let calls = CallCounter()
        let registrar = makeRegistrar(
            status: { statuses.removeFirst() },
            register: { calls.increment() }
        )

        XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .registered)
        XCTAssertEqual(calls.snapshot(), 1)
    }

    func testNotFoundServiceRegisters() {
        var statuses: [DaemonAgentRegistrar.ServiceStatus] = [.notFound, .enabled]
        let calls = CallCounter()
        let registrar = makeRegistrar(
            status: { statuses.removeFirst() },
            register: { calls.increment() }
        )

        XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .registered)
        XCTAssertEqual(calls.snapshot(), 1)
    }

    func testUnknownServiceStatusDoesNotRegister() {
        let calls = CallCounter()
        let registrar = makeRegistrar(
            status: { .unknown },
            register: { calls.increment() }
        )

        XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .failed("unknown SMAppService status"))
        XCTAssertEqual(calls.snapshot(), 0)
    }

    func testRegistrationFailureReportsFailure() {
        struct RegistrationError: Error, CustomStringConvertible {
            var description: String { "invalid signature" }
        }

        let registrar = makeRegistrar(
            status: { .notRegistered },
            register: { throw RegistrationError() }
        )

        XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .failed("invalid signature"))
    }

    func testRegistrationFailureReportsRequiresApprovalWhenStatusChanges() {
        var statuses: [DaemonAgentRegistrar.ServiceStatus] = [.notRegistered, .requiresApproval]
        let registrar = makeRegistrar(
            status: { statuses.removeFirst() },
            register: { throw NSError(domain: "SM", code: 10) }
        )

        XCTAssertEqual(registrar.registerIfNeeded(daemonAnswers: false), .requiresApproval)
    }

    func testCurrentStatusReflectsDependency() {
        let registrar = makeRegistrar(
            status: { .enabled },
            register: {}
        )

        XCTAssertEqual(registrar.currentStatus(), .enabled)
    }
}
