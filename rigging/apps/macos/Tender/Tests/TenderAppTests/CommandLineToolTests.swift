import Foundation
import XCTest
@testable import TenderApp

/// Real files in a temporary home: the link step is plain filesystem work.
final class CommandLineToolTests: XCTestCase {
    var home: URL!
    var bundle: URL!

    override func setUpWithError() throws {
        home = FileManager.default.temporaryDirectory.appending(path: "tender-tool-\(UUID().uuidString)")
        bundle = home.appending(path: "Applications/Tender.app")
        try FileManager.default.createDirectory(at: bundle.appending(path: "Contents/MacOS"), withIntermediateDirectories: true)
        FileManager.default.createFile(atPath: bundle.appending(path: "Contents/MacOS/tender").path(percentEncoded: false), contents: Data())
    }

    override func tearDownWithError() throws {
        try FileManager.default.removeItem(at: home)
    }

    func destination(_ tool: CommandLineTool) throws -> String {
        try FileManager.default.destinationOfSymbolicLink(atPath: tool.link.path(percentEncoded: false))
    }

    func testLinksIntoTheBundleCreatingTheDirectory() throws {
        let tool = CommandLineTool.tender(home: home, bundle: bundle)
        XCTAssertEqual(try tool.install(), .linked(tool.link))
        XCTAssertEqual(try destination(tool), tool.target.path(percentEncoded: false))
        XCTAssertEqual(try tool.install(), .alreadyLinked(tool.link))
    }

    func testRepointsALinkToAnotherCopy() throws {
        let tool = CommandLineTool.tender(home: home, bundle: bundle)
        try FileManager.default.createDirectory(at: tool.link.deletingLastPathComponent(), withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(atPath: tool.link.path(percentEncoded: false), withDestinationPath: "/nowhere/tender")
        XCTAssertEqual(try tool.install(), .linked(tool.link))
        XCTAssertEqual(try destination(tool), tool.target.path(percentEncoded: false))
    }

    func testNeverOverwritesAFile() throws {
        let tool = CommandLineTool.tender(home: home, bundle: bundle)
        try FileManager.default.createDirectory(at: tool.link.deletingLastPathComponent(), withIntermediateDirectories: true)
        FileManager.default.createFile(atPath: tool.link.path(percentEncoded: false), contents: Data("#!/bin/sh\n".utf8))
        guard case .refused = try tool.install() else { return XCTFail("a file was replaced") }
        XCTAssertEqual(FileManager.default.contents(atPath: tool.link.path(percentEncoded: false)), Data("#!/bin/sh\n".utf8))
    }
}
