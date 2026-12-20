// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Tender",
    platforms: [.macOS(.v13)],
    products: [
        .executable(name: "Tender", targets: ["Tender"]),
    ],
    targets: [
        // The logic, kept apart from main so the tests can import it.
        .target(name: "TenderApp"),
        .executableTarget(name: "Tender", dependencies: ["TenderApp"]),
        .testTarget(name: "TenderAppTests", dependencies: ["TenderApp"]),
    ]
)
