// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Tender",
    platforms: [.macOS(.v13)],
    products: [
        .executable(name: "tenderctl", targets: ["tenderctl"]),
    ],
    targets: [
        // tenderctl, not Tender: Contents/MacOS/Tender and Contents/MacOS/tender
        // would be one file on a case-insensitive volume, the default on a Mac.
        // The logic, kept apart from main so the tests can import it.
        .target(name: "TenderApp"),
        .executableTarget(name: "tenderctl", dependencies: ["TenderApp"]),
        .testTarget(name: "TenderAppTests", dependencies: ["TenderApp"]),
    ]
)
