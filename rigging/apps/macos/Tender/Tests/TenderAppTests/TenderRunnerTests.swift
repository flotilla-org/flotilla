import Foundation
import XCTest
@testable import TenderApp

/// A stand-in for SMAppService and launchd, recording what the runner asked of them.
final class World: @unchecked Sendable {
    let lock = NSLock()
    var status: AgentStatus = .notRegistered
    var statusAfterRegister: AgentStatus = .enabled
    var registerError: Error?
    var legacyPresent = false
    var calls: [String] = []
    var output: [String] = []

    func locked<T>(_ body: () throws -> T) rethrows -> T {
        lock.lock()
        defer { lock.unlock() }
        return try body()
    }

    func record(_ call: String) { locked { calls.append(call) } }

    var agent: AgentService {
        AgentService(
            status: { self.locked { self.status } },
            register: {
                self.record("register")
                try self.locked {
                    self.status = self.statusAfterRegister
                    if let error = self.registerError { throw error }
                }
            },
            unregister: {
                self.record("unregister")
                self.locked { self.status = .notRegistered }
            },
            openLoginItemsSettings: { self.record("openLoginItems") }
        )
    }

    var legacy: LegacyAgent {
        LegacyAgent(
            plist: URL(fileURLWithPath: "/Users/p/Library/LaunchAgents/work.flotilla.tender.plist"),
            exists: { _ in self.locked { self.legacyPresent } },
            bootout: { _ in self.record("bootout") },
            remove: { _ in
                self.record("remove")
                self.locked { self.legacyPresent = false }
            }
        )
    }

    var runner: TenderRunner {
        TenderRunner(
            agent: agent,
            legacy: legacy,
            tool: CommandLineTool(link: URL(fileURLWithPath: "/tmp/unused"), target: URL(fileURLWithPath: "/tmp/unused")),
            print: { line in self.locked { self.output.append(line) } }
        )
    }
}

struct Refused: Error {}

final class TenderRunnerTests: XCTestCase {
    func testParsesTheVerbsAndDefaultsToRegister() {
        XCTAssertEqual(TenderCommand.parse([]), .register(adopt: false, replace: false))
        XCTAssertEqual(TenderCommand.parse(["-psn_0_12345"]), .register(adopt: false, replace: false))
        XCTAssertEqual(TenderCommand.parse(["register", "--replace", "--adopt"]), .register(adopt: true, replace: true))
        XCTAssertEqual(TenderCommand.parse(["status"]), .status)
        XCTAssertEqual(TenderCommand.parse(["install-command-line-tools"]), .installCommandLineTools)
        XCTAssertNil(TenderCommand.parse(["register", "--force"]))
        XCTAssertNil(TenderCommand.parse(["status", "--adopt"]))
        XCTAssertNil(TenderCommand.parse(["serve"]))
    }

    func testRegistersAnUnregisteredAgent() async {
        let world = World()
        let exit = await world.runner.run(.register(adopt: false, replace: false))
        XCTAssertEqual(exit, .ok)
        XCTAssertEqual(world.calls, ["register"])
    }

    func testAnEnabledAgentIsLeftAlone() async {
        let world = World()
        world.status = .enabled
        let exit = await world.runner.run(.register(adopt: false, replace: false))
        XCTAssertEqual(exit, .ok)
        XCTAssertEqual(world.calls, [])
    }

    func testWaitingForApprovalOpensLoginItemsAndIsNotAFailure() async {
        let world = World()
        world.statusAfterRegister = .requiresApproval
        world.registerError = Refused()
        let exit = await world.runner.run(.register(adopt: false, replace: false))
        XCTAssertEqual(exit, .awaitingApproval)
        XCTAssertEqual(world.calls, ["register", "openLoginItems"])
    }

    func testARegisterErrorThatLeavesItUnregisteredFails() async {
        let world = World()
        world.statusAfterRegister = .notRegistered
        world.registerError = Refused()
        let exit = await world.runner.run(.register(adopt: false, replace: false))
        XCTAssertEqual(exit, .failed)
    }

    func testFleetInstallsAgentBlocksRegisteringUntilAdopted() async {
        let world = World()
        world.legacyPresent = true
        let exit = await world.runner.run(.register(adopt: false, replace: false))
        XCTAssertEqual(exit, .legacyAgentPresent)
        XCTAssertEqual(world.calls, [], "nothing is registered beside fleet-install's agent")
    }

    func testAdoptingRetiresFleetInstallsAgentBeforeRegistering() async {
        let world = World()
        world.legacyPresent = true
        let exit = await world.runner.run(.register(adopt: true, replace: false))
        XCTAssertEqual(exit, .ok)
        XCTAssertEqual(world.calls, ["bootout", "remove", "register"])
    }

    func testReplaceUnregistersBeforeRegisteringAgain() async {
        let world = World()
        world.status = .enabled
        let exit = await world.runner.run(.register(adopt: false, replace: true))
        XCTAssertEqual(exit, .ok)
        XCTAssertEqual(world.calls, ["unregister", "register"])
    }

    func testUnregisteringAnUnregisteredAgentDoesNothing() async {
        let world = World()
        let exit = await world.runner.run(.unregister)
        XCTAssertEqual(exit, .ok)
        XCTAssertEqual(world.calls, [])
    }
}
