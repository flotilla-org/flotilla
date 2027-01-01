import XCTest
@testable import PortholeHelper

final class LaunchdJobTests: XCTestCase {
    func testReadsWhatLaunchctlPrints() {
        let cases: [(Int32, String, LaunchdJob)] = [
            (113, "", .missing),
            (0, "\tstate = running\n\tlast exit code = (never exited)\n", .loaded),
            (0, "\tstate = spawn scheduled\n\tlast exit code = 78: EX_CONFIG\n", .refused),
            (0, "\tstate = running\n\tlast exit code = 78: EX_CONFIG\n", .loaded),
            (0, "\tstate = not running\n\tlast exit code = 1\n", .loaded),
            (1, "", .unknown),
        ]
        for (status, output, expected) in cases {
            XCTAssertEqual(LaunchdJob(printStatus: status, output: output), expected, output)
        }
    }
}
